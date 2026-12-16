//! The window's root view: sign-in until a session connects, then chat. A
//! saved session reconnects at launch without asking again.

use std::{path::PathBuf, time::Duration};

use gpui::{
    AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Task, Window, deferred, div, px,
};
use gpui_component::{
    ActiveTheme as _, TitleBar, WindowExt as _,
    button::{Button, ButtonVariants as _},
    spinner::Spinner,
    v_flex,
};
use ripcord_client::{Error, protocol::close};

use crate::{
    chat::{ChatView, SignedOut},
    connect::{self, ConnectView, Connected},
    store,
};

/// Only the main Windows window uses `TitleBar::window_options()`. The voice
/// benchmark keeps its native caption and its per-participant title.
pub struct WindowsFrame(pub Entity<RipcordApp>);

impl Render for WindowsFrame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let caption = TitleBar::new()
            .bg(cx.theme().title_bar)
            .border_b_0()
            .pl_0()
            .child(
                div()
                    .pl(px(14.))
                    .truncate()
                    .text_size(px(11.))
                    .font_weight(FontWeight::BLACK)
                    .text_color(cx.theme().muted_foreground)
                    .child(store::APP_NAME.to_ascii_uppercase()),
            );
        // Root's sheet and dialog backdrops block hit tests across the window.
        // Defer the caption above them, but let dialog surfaces paint over it.
        let bar = div()
            .debug_selector(|| "window-caption".into())
            .flex_none()
            .occlude()
            .child(caption);
        v_flex()
            .size_full()
            .child(deferred(bar))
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
                        .gap_3()
                        .child(Spinner::new())
                        .child(match failed {
                            Some(_) => format!("Reconnecting to {server_url}…"),
                            None => format!("Connecting to {server_url}…"),
                        })
                        .children(failed.clone().map(|failed| {
                            div()
                                .text_sm()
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
