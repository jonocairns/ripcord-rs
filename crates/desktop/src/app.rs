//! The window's root view: sign-in until a session connects, then chat. A
//! saved session reconnects at launch without asking again.

use std::path::PathBuf;

use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};
use gpui_component::{ActiveTheme as _, spinner::Spinner};

use crate::{
    chat::{ChatView, SignedOut},
    connect::{self, ConnectView, Connected},
    store,
};

pub enum Screen {
    /// Reconnecting with the saved tokens.
    Resuming,
    Connect(Entity<ConnectView>),
    Chat(Entity<ChatView>),
}

pub struct RipcordApp {
    dir: PathBuf,
    pub screen: Screen,
    _subscription: Option<Subscription>,
}

impl RipcordApp {
    /// Opens the session saved in `dir`, or the sign-in screen.
    pub fn new(dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = store::load(&dir);
        let mut this = Self {
            dir: dir.clone(),
            screen: Screen::Resuming,
            _subscription: None,
        };
        match (saved.server_url, saved.tokens) {
            (Some(server_url), Some(tokens)) => {
                let auth = ripcord_client::Auth::new(&server_url);
                let connected = connect::connect(auth, tokens, dir, cx);
                cx.spawn_in(window, async move |this, cx| {
                    let connected = connected.await;
                    this.update_in(cx, |this, window, cx| match connected {
                        Ok(client) => this.show_chat(Connected { client, server_url }, window, cx),
                        Err(error) => this.show_connect(
                            Some(server_url),
                            Some(connect::describe(&error)),
                            window,
                            cx,
                        ),
                    })
                })
                .detach();
            }
            (server_url, _) => this.show_connect(server_url, None, window, cx),
        }
        this
    }

    fn show_connect(
        &mut self,
        server_url: Option<String>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            Screen::Resuming => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(cx.theme().background)
                .child(Spinner::new())
                .into_any_element(),
            Screen::Connect(view) => view.clone().into_any_element(),
            Screen::Chat(view) => view.clone().into_any_element(),
        }
    }
}
