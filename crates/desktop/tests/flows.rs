//! Headless GPUI flows against a real server. `scripts/e2e.sh` runs them with
//! `RIPCORD_E2E_URL` and `RIPCORD_E2E_SECRET_TOKEN` set; without them they
//! are ignored. Each flow opens the real `RipcordApp` in a test window, drives
//! it through its views, and lets every change draw a frame.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{AppContext as _, Entity, TestAppContext, TestDispatcher, VisualTestContext};
use gpui_component::Root;
use ripcord_client::{
    Auth, Client,
    protocol::{
        ChannelKind, PresenceStatus,
        http::{LoginRequest, LoginResponse},
        methods::{
            ClaimOwnership, ClaimOwnershipParams, PasswordParams, TotpConfirm, TotpConfirmParams,
            TotpSetup,
        },
    },
};
use ripcord_desktop::{
    app::{RipcordApp, Screen},
    chat::ChatView,
    connect::ConnectView,
    settings::Page,
};

const WAIT: Duration = Duration::from_secs(15);
const PASSWORD: &str = "desktop-flows-1";

fn url() -> String {
    std::env::var("RIPCORD_E2E_URL").expect("RIPCORD_E2E_URL")
}

/// A unique name per run, so flows can rerun against one server.
fn unique(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    format!("{prefix}{}", nanos % 1_000_000)
}

/// A tokio runtime for the test's own direct client calls.
fn tokio() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

struct Harness {
    cx: &'static mut VisualTestContext,
    app: Entity<RipcordApp>,
    _dir: TempDir,
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Opens the app in a test window with an empty session dir. The network
/// runs on real threads, so the test scheduler may park while it waits.
fn open_app() -> Harness {
    let dispatcher = TestDispatcher::new(0);
    dispatcher.allow_parking();
    let cx = Box::leak(Box::new(TestAppContext::build(dispatcher, None)));
    cx.update(ripcord_desktop::init);
    let dir = std::env::temp_dir().join(unique("ripcord-desktop-flows-"));
    let session = dir.clone();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| RipcordApp::new(session, window, cx));
        Root::new(view, window, cx)
    });
    let app = cx
        .update(|_, cx| root.read(cx).view().clone())
        .downcast::<RipcordApp>()
        .unwrap();
    Harness {
        cx,
        app,
        _dir: TempDir(dir),
    }
}

impl Harness {
    /// Runs the app until `done` holds, letting network results arrive.
    fn wait_until(&mut self, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        let start = Instant::now();
        loop {
            self.cx.run_until_parked();
            if done(self.cx) {
                return;
            }
            assert!(start.elapsed() < WAIT, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn connect_view(&mut self) -> Entity<ConnectView> {
        let app = self.app.clone();
        self.wait_until("the sign-in screen", |cx| {
            cx.update(|_, cx| matches!(app.read(cx).screen, Screen::Connect(_)))
        });
        self.cx.update(|_, cx| match &app.read(cx).screen {
            Screen::Connect(view) => view.clone(),
            _ => unreachable!(),
        })
    }

    fn chat_view(&mut self) -> Entity<ChatView> {
        let app = self.app.clone();
        self.wait_until("the chat screen", |cx| {
            cx.update(|_, cx| matches!(app.read(cx).screen, Screen::Chat(_)))
        });
        self.cx.update(|_, cx| match &app.read(cx).screen {
            Screen::Chat(view) => view.clone(),
            _ => unreachable!(),
        })
    }

    fn type_into(
        &mut self,
        input: impl Fn(&ConnectView) -> &Entity<gpui_component::input::InputState>,
        view: &Entity<ConnectView>,
        text: &str,
    ) {
        let text = text.to_string();
        self.cx.update(|window, cx| {
            let input = input(view.read(cx)).clone();
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        });
    }

    fn submit(&mut self, view: &Entity<ConnectView>) {
        self.cx
            .update(|window, cx| view.update(cx, |view, cx| view.submit(window, cx)));
    }

    /// Server step, then login with `identity`, ending on the step after it.
    fn sign_in(&mut self, identity: &str) -> Entity<ConnectView> {
        let view = self.connect_view();
        self.type_into(|v| &v.url, &view, &url());
        self.submit(&view);
        let v = view.clone();
        self.wait_until("the login step", |cx| {
            cx.update(|_, cx| v.read(cx).step() == "login")
        });
        self.type_into(|v| &v.identity, &view, identity);
        self.type_into(|v| &v.password, &view, PASSWORD);
        self.submit(&view);
        view
    }
}

fn register(
    auth: &Auth,
    rt: &tokio::runtime::Runtime,
    identity: &str,
) -> ripcord_client::protocol::Tokens {
    let request = LoginRequest {
        identity: identity.into(),
        password: PASSWORD.into(),
        ..Default::default()
    };
    match rt.block_on(auth.login(&request)).unwrap() {
        LoginResponse::Ok(tokens) => tokens,
        other => panic!("expected tokens, got {other:?}"),
    }
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn sign_in_pick_a_channel_and_see_presence() {
    let mut h = open_app();

    // A wrong server address shows an error and stays on the server step.
    let view = h.connect_view();
    h.type_into(|v| &v.url, &view, "127.0.0.1:9");
    h.submit(&view);
    let v = view.clone();
    h.wait_until("the unreachable-server error", |cx| {
        cx.update(|_, cx| !v.read(cx).is_busy() && v.read(cx).error().is_some())
    });
    assert_eq!(h.cx.update(|_, cx| view.read(cx).step()), "server");

    let identity = unique("alice");
    h.sign_in(&identity);
    let chat = h.chat_view();

    // The session is saved, so the tokens can be reused at the next launch.
    let saved = ripcord_desktop::store::load(&h._dir.0);
    assert_eq!(saved.server_url.as_deref(), Some(url().as_str()));
    assert!(saved.tokens.is_some());

    // The first text channel opens; picking another one moves the selection.
    let text_channels: Vec<i64> = h.cx.update(|_, cx| {
        chat.read(cx)
            .ordered_channels()
            .into_iter()
            .filter(|c| c.kind == ChannelKind::Text)
            .map(|c| c.id)
            .collect()
    });
    assert!(text_channels.len() >= 2, "the seed has two text channels");
    assert_eq!(
        h.cx.update(|_, cx| chat.read(cx).selected),
        Some(text_channels[0])
    );
    h.cx.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.select(Some(text_channels[1]), window, cx)
        })
    });
    h.cx.run_until_parked();
    assert_eq!(
        h.cx.update(|_, cx| chat.read(cx).selected),
        Some(text_channels[1])
    );

    // Another member coming online shows in the member list.
    let rt = tokio();
    let auth = Auth::new(&url());
    let bob = unique("bob");
    let mut tokens = register(&auth, &rt, &bob);
    let bob_client = rt.block_on(Client::connect(auth, &mut tokens)).unwrap();
    let bob_id = bob_client.state().me.id;
    let c = chat.clone();
    h.wait_until("bob online in the member list", |cx| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .members
                .get(&bob_id)
                .is_some_and(|m| m.status == PresenceStatus::Online)
        })
    });
    drop(bob_client);
    h.wait_until("bob offline in the member list", |cx| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .members
                .get(&bob_id)
                .is_some_and(|m| m.status == PresenceStatus::Offline)
        })
    });

    // Signing out forgets the session and returns to sign-in.
    h.cx.update(|_, cx| chat.update(cx, |chat, cx| chat.sign_out(cx)));
    h.connect_view();
    assert_eq!(ripcord_desktop::store::load(&h._dir.0).tokens, None);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn two_factor_sign_in_with_a_code_and_a_recovery_code() {
    // Enrol carol in 2FA directly, keeping her secret and recovery codes.
    let rt = tokio();
    let auth = Auth::new(&url());
    let carol = unique("carol");
    let mut tokens = register(&auth, &rt, &carol);
    let client = rt.block_on(Client::connect(auth, &mut tokens)).unwrap();
    let setup = rt
        .block_on(client.request::<TotpSetup>(PasswordParams {
            password: PASSWORD.into(),
        }))
        .unwrap();
    // The server takes each code once, from the current step or one either
    // side, so enrolment and sign-in use different steps.
    let code = |offset_steps: i64| {
        let totp = totp_rs::Builder::new()
            .with_secret(totp_rs::Secret::try_from_base32(&setup.secret).unwrap())
            .build()
            .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        totp.generate((now + offset_steps * 30) as u64).to_string()
    };
    rt.block_on(client.request::<TotpConfirm>(TotpConfirmParams {
        setup_token: setup.setup_token.clone(),
        code: code(0),
    }))
    .unwrap();
    drop(client);

    // With an authenticator code.
    let mut h = open_app();
    let view = h.sign_in(&carol);
    let v = view.clone();
    h.wait_until("the 2FA step", |cx| {
        cx.update(|_, cx| v.read(cx).step() == "2fa")
    });
    h.type_into(|v| &v.code, &view, &code(1));
    h.submit(&view);
    let chat = h.chat_view();
    h.cx.update(|_, cx| chat.update(cx, |chat, cx| chat.sign_out(cx)));

    // A wrong code is refused; then a recovery code works.
    let view = h.sign_in(&carol);
    let v = view.clone();
    h.wait_until("the 2FA step", |cx| {
        cx.update(|_, cx| v.read(cx).step() == "2fa")
    });
    h.type_into(|v| &v.code, &view, "000000");
    h.submit(&view);
    h.wait_until("the wrong-code error", |cx| {
        cx.update(|_, cx| !v.read(cx).is_busy() && v.read(cx).error().is_some())
    });
    h.cx.update(|_, cx| view.update(cx, |view, cx| view.set_recovery(true, cx)));
    h.type_into(|v| &v.code, &view, &setup.recovery_codes[0]);
    h.submit(&view);
    h.chat_view();
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn an_owner_opens_every_admin_page() {
    let mut h = open_app();
    let identity = unique("olivia");
    h.sign_in(&identity);
    let chat = h.chat_view();

    // Claim ownership through the app's own client.
    let token = std::env::var("RIPCORD_E2E_SECRET_TOKEN").expect("RIPCORD_E2E_SECRET_TOKEN");
    let client: Arc<Client> = h.cx.update(|_, cx| chat.read(cx).client.clone());
    tokio()
        .block_on(client.request::<ClaimOwnership>(ClaimOwnershipParams { token }))
        .unwrap();
    let c = chat.clone();
    h.wait_until("the owner role", |cx| {
        cx.update(|_, cx| c.read(cx).state.is_owner())
    });

    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    let pages = h.cx.update(|_, cx| settings.read(cx).pages());
    assert_eq!(
        pages,
        [
            Page::Account,
            Page::Server,
            Page::Channels,
            Page::Roles,
            Page::Invites
        ]
    );
    for page in pages {
        h.cx.update(|window, cx| settings.update(cx, |s, cx| s.open(page, window, cx)));
        h.cx.run_until_parked();
        assert_eq!(h.cx.update(|_, cx| settings.read(cx).page), page);
    }

    // Creating an invite lists it.
    h.cx.update(|window, cx| settings.update(cx, |s, cx| s.create_invite(window, cx)));
    let s = settings.clone();
    h.wait_until("the new invite", |cx| {
        cx.update(|_, cx| !s.read(cx).invites.is_empty())
    });
}
