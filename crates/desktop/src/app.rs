//! The window's root view: sign-in until a session connects, then chat. A
//! saved session reconnects at launch without asking again.

#[cfg(test)]
mod tests;
#[cfg(any(windows, test))]
pub(crate) mod updates;
#[cfg(any(windows, test))]
pub use updates::start_updates;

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
    button::ButtonVariants as _,
    dialog::{AlertDialog, Dialog, DialogFooter, DialogId},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use ripcord_client::{
    Auth, Client, Error,
    protocol::{Tokens, close},
};

use crate::{
    chat::{ChatView, SignedOut},
    connect::{self, Authenticated, ConnectView, Connected},
    net,
    store::{self, Session, Store},
    theme::{Role, TypeStyle as _, palette, radius, resolve, size, space, ui},
    widgets,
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

/// At this width the channel sidebar is already at its minimum. Leave room
/// for a compact title and Members before sharing the row with native buttons.
pub(crate) fn split_chat_caption(window: &Window, cx: &App) -> bool {
    let sidebar = crate::chat::Panel::Channels.min();
    windows_frame(window, cx)
        && window.viewport_size().width
            < CAPTION_BUTTON_WIDTH * 3. + crate::ui_px(f32::from(sidebar) + 234., cx)
}

/// Only a separate caption takes height away from chat and its drawers.
pub(crate) fn chat_height(window: &Window, cx: &App) -> Pixels {
    let height = window.viewport_size().height;
    if split_chat_caption(window, cx) {
        height - CAPTION_HEIGHT
    } else {
        height
    }
}

// Interactive children occlude the drag region so Windows leaves their clicks to GPUI.
pub(crate) fn sidebar_header(
    title: Option<&'static str>,
    back: impl IntoElement,
    window: &Window,
    cx: &App,
) -> gpui::Div {
    let colors = palette(cx);
    h_flex()
        .h(size::HEADER)
        .flex_none()
        .type_role(Role::Title)
        .text_color(colors.heading)
        .border_b_1()
        .border_color(colors.rule)
        .when(windows_frame(window, cx), |el| {
            el.window_control_area(WindowControlArea::Drag)
        })
        .px(space::SM)
        .gap(space::XS)
        .child(div().occlude().child(back))
        .children(title)
}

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
        build(dialog.centered().mt(offset), window, cx)
    })
}

/// The stock alert maps Enter to OK even when Cancel has focus. Keep the
/// destructive action behind an explicit click or its own keyboard focus.
pub(crate) fn confirm(
    window: &mut Window,
    cx: &mut App,
    id: &'static str,
    action: &'static str,
    cancel: &'static str,
    build: impl Fn(AlertDialog, &App) -> AlertDialog + 'static,
    apply: impl Fn(&mut Window, &mut App) + Clone + 'static,
) {
    let approval = cx.focus_handle();
    let offset = caption_height(window, cx) / 2.;
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        let approval = approval.clone();
        let click = apply.clone();
        let key = apply.clone();
        build(dialog, cx)
            .centered()
            .mt(offset)
            .width(crate::ui_px(420., cx).min(window.viewport_size().width - crate::ui_px(24., cx)))
            .footer(
                DialogFooter::new()
                    .child(
                        widgets::button("cancel")
                            .label(cancel)
                            .on_click(|_, w, cx| w.close_dialog(cx)),
                    )
                    .child(
                        widgets::button(id)
                            .label(action)
                            .debug_selector(move || id.into())
                            .danger()
                            .track_focus(&approval)
                            .on_click(move |_, w, cx| {
                                w.close_dialog(cx);
                                click(w, cx);
                            }),
                    ),
            )
            .on_ok(move |_, window, cx| {
                if approval.is_focused(window) {
                    key(window, cx);
                }
                true
            })
    });
}

#[cfg(windows)]
pub(crate) fn hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;

    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(HWND(handle.hwnd.get() as *mut _))
}

// GPUI's Windows zoom() only maximizes. Post the matching system command for
// accessibility requests so Restore works and Close follows the OS close path.
#[cfg(windows)]
fn invoke_caption(window: &Window, area: WindowControlArea) {
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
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
    let Some(hwnd) = hwnd(window) else { return };
    // SAFETY: the HWND belongs to this live window and the command holds no pointers.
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
        let (integrated, split) = match &self.0.read(cx).screen {
            Screen::Chat(chat) if !chat.read(cx).state.me.must_change_password => {
                let split = chat.read(cx).settings.is_none() && split_chat_caption(window, cx);
                (!split, split)
            }
            #[cfg(debug_assertions)]
            Screen::Connect(connect) if connect.read(cx).library.is_some() => (true, false),
            _ => (false, false),
        };
        // Members opens below the whole header. Only a tall dialog can reach
        // up to the 32px caption.
        let sheet = window.has_active_sheet(cx);
        let dialog = window.has_active_dialog(cx);
        let height = if integrated && !dialog {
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
                .when(!split, |bar| {
                    bar.child(
                        brand("Ripcord", None, cx)
                            .ml(space::LG)
                            .debug_selector(|| "caption-brand".into()),
                    )
                })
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
            // Let the sheet's backdrop dim the entire header continuously.
            .when(integrated && !sheet, |el| el.bg(colors.chat))
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                gpui_component::GlobalState::suppress_text_selection(cx)
            })
            .when(!integrated, |el| {
                let el = el
                    .bg(colors.navigation)
                    .child(div().flex_1().min_w_0().child(caption()));
                #[cfg(any(windows, test))]
                let el = el.when(!split && !sheet && !dialog, |el| {
                    el.children(updates::icon(None, cx))
                });
                el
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
        // Keep window controls above menus and dialogs, but below passive tooltips.
        let bar = deferred(bar).with_priority(gpui_base::POPUP_PRIORITY + 1);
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
    Storage,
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

enum Pending {
    Restore,
    Save(Session, Tokens),
    Rotate(Session, Tokens),
    Clear(Session, Option<String>),
}

pub struct RipcordApp {
    store: Store,
    pending: Option<Pending>,
    pub screen: Screen,
    _subscription: Option<Subscription>,
    _resume: Option<Task<()>>,
}

impl RipcordApp {
    /// Opens the session saved in `dir`, or the sign-in screen.
    pub fn new(dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_store(Store::new(dir), window, cx)
    }

    pub fn with_store(store: Store, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::messages::sweep_media(&store.dir);
        crate::apply_zoom(store::zoom(&store.dir), cx);
        let mut this = Self {
            store,
            pending: None,
            screen: Screen::Storage,
            _subscription: None,
            _resume: None,
        };
        this.persist(Pending::Restore, window, cx);
        this
    }

    /// The voice benchmark already signed in and never needs a saved login.
    pub fn temporary(
        dir: PathBuf,
        server_url: String,
        tokens: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            store: Store::new(dir),
            pending: None,
            screen: Screen::Storage,
            _subscription: None,
            _resume: None,
        };
        this.resume(Session::new(None, server_url), tokens, window, cx);
        this
    }

    fn persist(&mut self, op: Pending, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Storage;
        self.pending = None;
        cx.notify();
        let store = self.store.clone();
        let task = cx.background_executor().spawn(async move {
            let result = match &op {
                Pending::Restore => store.restore(),
                Pending::Save(session, tokens) => session
                    .save(tokens)
                    .map(|_| Some((session.clone(), tokens.clone()))),
                Pending::Rotate(session, tokens) => session
                    .rotate(tokens)
                    .map(|_| Some((session.clone(), tokens.clone()))),
                Pending::Clear(session, _) => {
                    crate::messages::sweep_media(&store.dir);
                    session.clear().map(|_| None)
                }
            };
            (op, result)
        });
        self._resume = Some(cx.spawn_in(window, async move |this, cx| {
            let (op, result) = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Some((session, tokens))) => this.resume(session, tokens, window, cx),
                Ok(None) => {
                    let (url, error) = match op {
                        Pending::Clear(session, error) => (Some(session.server_url), error),
                        _ => (this.store.address().or_else(store::initial_server), None),
                    };
                    this.show_connect(url, error, false, window, cx);
                }
                Err(_) => {
                    this.pending = Some(op);
                    cx.notify();
                }
            });
        }));
    }

    /// Reconnects with the saved tokens until it works. Only a refused
    /// session or a ban sends the user back to sign-in; an unreachable
    /// server (offline, Wi-Fi not up yet, a restart) is retried.
    fn resume(
        &mut self,
        session: Session,
        mut tokens: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keep the vault entry, but never retry or repoint old HTTP tokens.
        if ripcord_client::server_origin(&session.server_url).is_none() {
            self.show_connect(
                Some(session.server_url),
                Some(connect::ADDRESS_ERROR.into()),
                false,
                window,
                cx,
            );
            return;
        }
        self.screen = Screen::Resuming {
            server_url: session.server_url.clone(),
            failed: None,
        };
        self._resume = Some(cx.spawn_in(window, async move |this, cx| {
            let mut delay = Duration::from_millis(500);
            loop {
                let auth = Auth::new(&session.server_url);
                let slot = session.clone();
                let Ok(attempt) = this.update(cx, |_, cx| {
                    net::spawn(cx, async move {
                        let mut current = tokens.clone();
                        let result = Client::connect(auth, &mut current).await;
                        // Even a failed handshake can spend a refresh token. Keep
                        // the write in the network task: Sign in instead drops
                        // the UI waiter, but the network task keeps running.
                        let saved = if current != tokens {
                            let fresh = current.clone();
                            tokio::task::spawn_blocking(move || slot.rotate(&fresh))
                                .await
                                .expect("saving credentials panicked")
                        } else {
                            Ok(())
                        };
                        (result, current, saved)
                    })
                }) else {
                    return;
                };
                let (result, current, saved) = attempt.await;
                tokens = current;
                if saved.is_err() {
                    let _ = this.update(cx, |this, cx| {
                        this.screen = Screen::Storage;
                        this.pending = Some(Pending::Rotate(session, tokens));
                        cx.notify();
                    });
                    return;
                }
                let retry = this.update_in(cx, |this, window, cx| match result {
                    Ok(client) => {
                        this.show_chat(
                            Connected {
                                client: Arc::new(client),
                                session: session.clone(),
                                saved_tokens: tokens.clone(),
                            },
                            window,
                            cx,
                        );
                        false
                    }
                    Err(Error::Closed(info))
                        if info.as_ref().is_some_and(|i| {
                            matches!(i.code, close::UNAUTHORIZED | close::BANNED)
                        }) =>
                    {
                        let error = Error::Closed(info);
                        this.persist(
                            Pending::Clear(session.clone(), Some(connect::describe(&error))),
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
        temporary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._resume = None;
        let server_url = server_url.map(|url| {
            ripcord_client::server_origin(&url)
                .or_else(store::initial_server)
                .unwrap_or(url)
        });
        let view = cx.new(|cx| ConnectView::new(server_url, error, window, cx));
        self._subscription = Some(cx.subscribe_in(
            &view,
            window,
            move |this, _, login: &Authenticated, window, cx| {
                let session = Session::new(
                    (!temporary).then(|| this.store.clone()),
                    login.server_url.clone(),
                );
                this.persist(Pending::Save(session, login.tokens.clone()), window, cx);
            },
        ));
        self.screen = Screen::Connect(view);
        cx.notify();
    }

    fn show_chat(&mut self, connected: Connected, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.store.dir.clone();
        let session = connected.session.clone();
        crate::idle::start(&connected.client, cx);
        let view = cx.new(|cx| ChatView::new(connected, dir, window, cx));
        self._subscription = Some(cx.subscribe_in(
            &view,
            window,
            move |this, _, signed_out: &SignedOut, window, cx| {
                // A profile dialog or members sheet would outlive its session.
                window.close_all_dialogs(cx);
                window.close_sheet(cx);
                this.persist(
                    Pending::Clear(session.clone(), signed_out.0.clone()),
                    window,
                    cx,
                )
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
            Screen::Storage => {
                let Some(op) = &self.pending else {
                    return div()
                        .size_full()
                        .bg(cx.theme().background)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Spinner::new())
                        .into_any_element();
                };
                let message = match op {
                    Pending::Restore => {
                        "Unlock your device’s credential store and try again. You can also sign in until you close Ripcord. Your previous session will stay where it is."
                    }
                    Pending::Save(..) | Pending::Rotate(..) => {
                        "Unlock your device’s credential store and try again, or continue without saving this sign-in."
                    }
                    Pending::Clear(..) => {
                        "Ripcord couldn’t remove the saved sign-in. Unlock your device’s credential store and try again."
                    }
                };
                let retry = cx.listener(|this, _, window, cx| {
                    if let Some(op) = this.pending.take() {
                        this.persist(op, window, cx);
                    }
                });
                let temporary = (!matches!(op, Pending::Clear(..))).then(|| {
                    cx.listener(|this, _, window, cx| match this.pending.take() {
                        Some(Pending::Save(session, tokens) | Pending::Rotate(session, tokens)) => {
                            this.resume(Session::new(None, session.server_url), tokens, window, cx)
                        }
                        Some(Pending::Restore) => {
                            this.show_connect(this.store.address(), None, true, window, cx)
                        }
                        _ => {}
                    })
                });
                connect::storage_prompt(message, retry, temporary, cx).into_any_element()
            }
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
                            widgets::button("sign-in-instead")
                                .debug_selector(|| "sign-in-instead".into())
                                .ghost()
                                .label("Sign in instead")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let server_url = match &this.screen {
                                        Screen::Resuming { server_url, .. } => {
                                            Some(server_url.clone())
                                        }
                                        _ => None,
                                    };
                                    this.show_connect(server_url, None, false, window, cx)
                                })),
                        ),
                )
                .into_any_element(),
            Screen::Connect(view) => view.clone().into_any_element(),
            Screen::Chat(view) => view.clone().into_any_element(),
        }
    }
}
