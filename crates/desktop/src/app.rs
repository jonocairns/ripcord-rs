//! The window's root view: sign-in until a session connects, then chat. A
//! saved session reconnects at launch without asking again.

use std::{
    path::PathBuf,
    sync::{Arc, LazyLock, OnceLock},
    time::Duration,
};

use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, StatefulInteractiveElement as _, Styled as _, Subscription,
    Task, Window, WindowControlArea, deferred, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Root, TitleBar, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::{Dialog, DialogId},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use ripcord_client::{Error, protocol::close};

use crate::{
    chat::{ChatView, SignedOut},
    connect::{self, ConnectView, Connected},
    store,
    theme::{Role, TypeStyle as _, palette, radius, resolve, size, space, ui},
};

/// Only the main Windows window uses `TitleBar::window_options()`. The voice
/// benchmark keeps its native caption and its per-participant title.
pub struct WindowsFrame(pub Entity<RipcordApp>);

// The reference's 32px also fits the two 16px margins reserved by Dialog.
pub const CAPTION_HEIGHT: Pixels = px(32.);
const CAPTION_BUTTON_WIDTH: Pixels = px(46.);

pub(crate) fn mark() -> gpui::Img {
    static MARK: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("mark.png").to_vec(),
        ))
    });
    img(MARK.clone()).flex_none()
}

pub(crate) fn brand(name: &str, logo: Option<gpui::Img>, cx: &App) -> gpui::Div {
    let colors = palette(cx);
    h_flex()
        .min_w_0()
        .gap(space::SM)
        .child(logo.unwrap_or_else(|| mark().w(ui(21.)).h(ui(16.))))
        .child(
            div()
                .min_w_0()
                .truncate()
                .type_role(Role::Title)
                .text_color(colors.heading)
                .child(name.to_owned()),
        )
        .when(cfg!(feature = "preview"), |el| {
            el.child(
                div()
                    .flex_none()
                    .rounded(radius::SM)
                    .px(ui(6.))
                    .py(ui(1.))
                    .bg(colors.accent.opacity(0.09))
                    .text_color(colors.accent)
                    .text_size(ui(11.))
                    .line_height(ui(15.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Preview"),
            )
        })
}

pub(crate) fn windows_frame(window: &Window, cx: &App) -> bool {
    Root::read(window, cx).view().entity_type() == std::any::TypeId::of::<WindowsFrame>()
}

pub(crate) fn caption_height(window: &Window, cx: &App) -> Pixels {
    if windows_frame(window, cx) {
        CAPTION_HEIGHT
    } else {
        px(0.)
    }
}

// Interactive children occlude the drag region so Windows leaves their clicks to GPUI.
pub(crate) fn main_header(window: &Window, cx: &App) -> gpui::Div {
    h_flex()
        .h(size::HEADER)
        .flex_none()
        .px(space::LG)
        .border_b_1()
        .border_color(palette(cx).rule)
        .when(windows_frame(window, cx), |el| {
            el.window_control_area(WindowControlArea::Drag)
                .pr(CAPTION_BUTTON_WIDTH * 3. + resolve(space::LG, cx))
        })
}

/// Dialog positions its surface against the whole viewport. Move it down half
/// a caption to center it in the client area, even when it fills both margins.
pub(crate) fn open_dialog(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
) -> DialogId {
    let offset = caption_height(window, cx) / 2.;
    window.open_dialog(cx, move |dialog, window, cx| {
        build(dialog.mt(offset), window, cx)
    })
}

// GPUI's Windows zoom() only maximizes. Post the matching system command for
// accessibility requests so Restore works and Close follows the OS close path.
#[cfg(windows)]
fn invoke_caption(window: &Window, area: WindowControlArea) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::{
            PostMessageW, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, WM_SYSCOMMAND,
        },
    };
    let command = match area {
        WindowControlArea::Min => SC_MINIMIZE,
        WindowControlArea::Max if window.is_maximized() => SC_RESTORE,
        WindowControlArea::Max => SC_MAXIMIZE,
        WindowControlArea::Close => SC_CLOSE,
        WindowControlArea::Drag => return,
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: the HWND belongs to this live window and the command holds no pointers.
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    if let Err(error) = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_SYSCOMMAND,
            WPARAM(command as usize),
            LPARAM(0),
        )
    } {
        tracing::warn!(%error, "could not invoke window control");
    }
}

impl Render for WindowsFrame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let integrated = matches!(&self.0.read(cx).screen, Screen::Chat(chat) if !chat.read(cx).state.me.must_change_password);
        // Sheets and tall dialogs can start immediately below the 32px caption.
        let height = if integrated && !window.has_active_sheet(cx) && !window.has_active_dialog(cx)
        {
            resolve(size::HEADER, cx) - px(1.)
        } else {
            size::TITLE_BAR
        };
        let theme = cx.theme();
        let colors = palette(cx);
        let caption = || {
            TitleBar::new()
                .window_controls(false)
                .h(size::TITLE_BAR)
                .bg(colors.navigation)
                .border_b_0()
                .pl_0()
                .child(
                    brand("Ripcord", None, cx)
                        .ml(space::LG)
                        .debug_selector(|| "caption-brand".into()),
                )
        };
        // Windows 11 and 10 share the caption glyph codes across both fonts.
        static CAPTION_FONT: OnceLock<&str> = OnceLock::new();
        let font = CAPTION_FONT.get_or_init(|| {
            let fonts = cx.text_system().all_font_names();
            if fonts.iter().any(|name| name == "Segoe Fluent Icons") {
                "Segoe Fluent Icons"
            } else {
                "Segoe MDL2 Assets"
            }
        });
        // The stock buttons don't expose UI Automation actions. Keep them
        // outside the drag area: Windows owns pointer clicks, AccessKit only
        // handles explicit Invoke requests. Neither adds stops to the tab order.
        let controls = [
            (WindowControlArea::Min, "Minimize", "\u{e921}"),
            if window.is_maximized() {
                (WindowControlArea::Max, "Restore", "\u{e923}")
            } else {
                (WindowControlArea::Max, "Maximize", "\u{e922}")
            },
            (WindowControlArea::Close, "Close", "\u{e8bb}"),
        ];
        let bar = h_flex()
            .debug_selector(|| "window-caption".into())
            .flex_none()
            .bg(if integrated {
                colors.chat
            } else {
                colors.navigation
            })
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                gpui_component::GlobalState::suppress_text_selection(cx)
            })
            .when(!integrated, |el| {
                el.child(div().flex_1().min_w_0().child(caption()))
            })
            .children(controls.into_iter().map(|(area, name, icon)| {
                let close = area == WindowControlArea::Close;
                div()
                    .id(name)
                    .debug_selector(move || format!("caption-{name}"))
                    .role(gpui::Role::Button)
                    .aria_label(name)
                    .window_control_area(area)
                    .on_a11y_action(gpui::AccessibleAction::Click, move |_, _window, _| {
                        #[cfg(windows)]
                        invoke_caption(_window, area);
                    })
                    .flex_none()
                    .w(CAPTION_BUTTON_WIDTH)
                    .h(height)
                    .font_family(*font)
                    .text_size(px(10.))
                    .line_height(height)
                    .text_center()
                    .text_color(colors.body)
                    .hover(|s| {
                        s.bg(if close {
                            theme.button_danger
                        } else {
                            colors.selected
                        })
                        .text_color(if close {
                            theme.button_danger_foreground
                        } else {
                            colors.heading
                        })
                    })
                    .active(|s| {
                        s.bg(if close {
                            theme.button_danger_active
                        } else {
                            colors.control_highlight
                        })
                    })
                    .child(icon)
            }));
        let bar = deferred(bar).with_priority(usize::MAX);
        v_flex()
            .size_full()
            .relative()
            .child(if integrated {
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .child(bar)
                    .into_any_element()
            } else {
                bar.into_any_element()
            })
            .child(div().flex_1().min_h_0().child(self.0.clone()))
    }
}

pub enum Screen {
    /// Connecting to `server_url` with the saved tokens, retrying with
    /// backoff while the server cannot be reached. `failed` says why the
    /// last attempt failed.
    Resuming {
        server_url: String,
        failed: Option<String>,
    },
    Connect(Entity<ConnectView>),
    Chat(Entity<ChatView>),
}

pub struct RipcordApp {
    dir: PathBuf,
    pub screen: Screen,
    _subscription: Option<Subscription>,
    _resume: Option<Task<()>>,
}

impl RipcordApp {
    /// Opens the session saved in `dir`, or the sign-in screen.
    pub fn new(dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::apply_zoom(store::zoom(&dir), cx);
        let saved = store::load(&dir);
        let mut this = Self {
            dir,
            // Replaced below, before the first frame.
            screen: Screen::Resuming {
                server_url: String::new(),
                failed: None,
            },
            _subscription: None,
            _resume: None,
        };
        match (saved.server_url, saved.tokens) {
            (Some(server_url), Some(_)) => this.resume(server_url, window, cx),
            (server_url, _) => {
                this.show_connect(server_url.or_else(store::initial_server), None, window, cx)
            }
        }
        this
    }

    /// Reconnects with the saved tokens until it works. Only a refused
    /// session or a ban sends the user back to sign-in; an unreachable
    /// server (offline, Wi-Fi not up yet, a restart) is retried.
    fn resume(&mut self, server_url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Resuming {
            server_url: server_url.clone(),
            failed: None,
        };
        self._resume = Some(cx.spawn_in(window, async move |this, cx| {
            let mut delay = Duration::from_millis(500);
            loop {
                // Each attempt reads the saved tokens again, since a failed
                // attempt may have refreshed and saved them.
                let Ok(attempt) = this.update(cx, |this, cx| {
                    let tokens = store::load(&this.dir).tokens?;
                    let auth = ripcord_client::Auth::new(&server_url);
                    Some(connect::connect(auth, tokens, this.dir.clone(), cx))
                }) else {
                    return;
                };
                let result = match attempt {
                    Some(attempt) => attempt.await,
                    None => Err(Error::Closed(None)),
                };
                let server_url = server_url.clone();
                let retry = this.update_in(cx, |this, window, cx| match result {
                    Ok(client) => {
                        this.show_chat(Connected { client, server_url }, window, cx);
                        false
                    }
                    Err(Error::Closed(info))
                        if info.as_ref().is_none_or(|i| {
                            matches!(i.code, close::UNAUTHORIZED | close::BANNED)
                        }) =>
                    {
                        let error = Error::Closed(info);
                        this.show_connect(
                            Some(server_url),
                            Some(connect::describe(&error)),
                            window,
                            cx,
                        );
                        false
                    }
                    Err(error) => {
                        if let Screen::Resuming { failed, .. } = &mut this.screen {
                            *failed = Some(connect::describe(&error));
                        }
                        cx.notify();
                        true
                    }
                });
                if !matches!(retry, Ok(true)) {
                    return;
                }
                cx.background_executor().timer(delay).await;
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        }));
        cx.notify();
    }

    fn show_connect(
        &mut self,
        server_url: Option<String>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._resume = None;
        let dir = self.dir.clone();
        let view = cx.new(|cx| ConnectView::new(dir, server_url, error, window, cx));
        self._subscription = Some(cx.subscribe_in(
            &view,
            window,
            |this, _, connected: &Connected, window, cx| {
                this.show_chat(
                    Connected {
                        client: connected.client.clone(),
                        server_url: connected.server_url.clone(),
                    },
                    window,
                    cx,
                )
            },
        ));
        self.screen = Screen::Connect(view);
        cx.notify();
    }

    fn show_chat(&mut self, connected: Connected, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        let server_url = connected.server_url.clone();
        let view = cx.new(|cx| ChatView::new(connected, dir, window, cx));
        self._subscription = Some(cx.subscribe_in(
            &view,
            window,
            move |this, _, signed_out: &SignedOut, window, cx| {
                // A profile dialog or members sheet would outlive its session.
                window.close_dialog(cx);
                window.close_sheet(cx);
                this.show_connect(Some(server_url.clone()), signed_out.0.clone(), window, cx)
            },
        ));
        self.screen = Screen::Chat(view);
        cx.notify();
    }
}

impl Render for RipcordApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::theme::{Role, TypeStyle as _, space};

        match &self.screen {
            Screen::Resuming { server_url, failed } => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(cx.theme().background)
                .child(
                    v_flex()
                        .items_center()
                        .gap(space::MD)
                        .type_role(Role::Navigation)
                        .child(Spinner::new())
                        .child(match failed {
                            Some(_) => format!("Reconnecting to {server_url}…"),
                            None => format!("Connecting to {server_url}…"),
                        })
                        .children(failed.clone().map(|failed| {
                            div()
                                .type_role(Role::Caption)
                                .text_color(cx.theme().muted_foreground)
                                .child(failed)
                        }))
                        .child(
                            Button::new("sign-in-instead")
                                .ghost()
                                .label("Sign in instead")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let server_url = match &this.screen {
                                        Screen::Resuming { server_url, .. } => {
                                            Some(server_url.clone())
                                        }
                                        _ => None,
                                    };
                                    this.show_connect(server_url, None, window, cx)
                                })),
                        ),
                )
                .into_any_element(),
            Screen::Connect(view) => view.clone().into_any_element(),
            Screen::Chat(view) => view.clone().into_any_element(),
        }
    }
}
