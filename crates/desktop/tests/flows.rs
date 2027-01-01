//! Headless GPUI flows against a real server. `scripts/e2e.sh` runs them with
//! `RIPCORD_E2E_URL` and `RIPCORD_E2E_SERVER_BIN` set; without them they
//! are ignored. Each flow opens the real `RipcordApp` in a test window, drives
//! it through its views, and lets every change draw a frame.

#[path = "support/vault.rs"]
mod vault;

use std::{
    path::PathBuf,
    sync::{Arc, LazyLock, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

use gpui::{AppContext as _, Entity, TestAppContext, TestDispatcher, VisualTestContext};
use gpui_component::{Root, WindowExt as _};
use livekit::prelude::TrackSource;
use ripcord_client::{
    Auth, Client, Sound, Status,
    protocol::{
        ChannelKind, ErrorCode, Event, LinkPreview, Message, Permission, PresenceStatus, Tokens,
        http::{LoginMode, LoginRequest, LoginResponse},
        methods::{
            BanUser, ChannelIdParams, CreateGroup, CreateGroupParams, DeleteChannel, DeleteUser,
            LeaveGroup, LeaveGroupParams, ModerateUserParams, PasswordParams, SendDirect,
            SendDirectParams, SendMessage, SendMessageParams, SetDirectBlock, SetDirectBlockParams,
            SignalTyping, ToggleReaction, ToggleReactionParams, TotpConfirm, TotpConfirmParams,
            TotpSetup, TypingParams, UpdateProfile, UpdateProfileParams, UpdateRole,
            UpdateRoleParams, UserIdParams,
        },
        voice::{VoiceJoin, VoiceJoinParams, VoiceSource, VoiceWatch, VoiceWatchParams},
    },
};
use ripcord_desktop::{
    app::{RipcordApp, Screen, WindowsFrame},
    chat::{Action, ChatView},
    connect::ConnectView,
    media::{
        ShareSound, ShareSource,
        capture::{Source, Sources},
        ptt::Held,
    },
    messages::MessageError,
    settings::Page,
    store::{Store, Vault},
    voice::open_picker,
};
use ripcord_e2e::peer::{Media, Peer};
use vault::TestVault;

const WAIT: Duration = Duration::from_secs(15);
static PASSWORD: LazyLock<String> = LazyLock::new(ripcord_e2e::setup::test_password);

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
    _dir: Arc<TempDir>,
    vault: Arc<TestVault>,
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Opens the app in a test window with an empty session dir.
fn open_app() -> Harness {
    let dir = TempDir(std::env::temp_dir().join(unique("ripcord-desktop-flows-")));
    open_app_in(Arc::new(dir), Arc::new(TestVault::default()))
}

/// Opens the app on the session saved in `dir`, as a relaunch does. The
/// network runs on real threads, so the test scheduler may park while it
/// waits.
fn open_app_in(dir: Arc<TempDir>, vault: Arc<TestVault>) -> Harness {
    let dispatcher = TestDispatcher::new(0);
    dispatcher.allow_parking();
    let cx = Box::leak(Box::new(TestAppContext::build(dispatcher, None)));
    cx.update(ripcord_desktop::init);
    // Flows act on settled layouts unless they explicitly advance the animation clock.
    cx.update(|cx| cx.set_reduce_motion(true));
    let session = Store::with_vault(dir.0.clone(), vault.clone());
    let (root, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| RipcordApp::with_store(session, window, cx));
        Root::new(view, window, cx)
    });
    let app = cx
        .update(|_, cx| root.read(cx).view().clone())
        .downcast::<RipcordApp>()
        .unwrap();
    Harness {
        cx,
        app,
        _dir: dir,
        vault,
    }
}

impl Harness {
    fn relaunch(&self) -> Self {
        open_app_in(self._dir.clone(), self.vault.clone())
    }

    fn use_windows_frame(&mut self) {
        self.cx.update(|window, cx| {
            let frame = cx.new(|_| WindowsFrame(self.app.clone()));
            window.replace_root(cx, |window, cx| Root::new(frame, window, cx));
        });
    }

    fn store(&self) -> Store {
        Store::with_vault(self._dir.0.clone(), self.vault.clone())
    }

    fn accessible(&mut self, role: &str, expected: &str) -> usize {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
        let tree: serde_json::Value = self.cx.update(|window, _| {
            serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap()
        });
        let nodes: Vec<_> = tree["nodes"]
            .as_object()
            .unwrap()
            .values()
            .map(|node| &node["aria"])
            .filter(|aria| aria["role"] == role)
            .collect();
        let count = nodes
            .iter()
            .filter(|aria| {
                ["label", "value"]
                    .iter()
                    .any(|key| aria[*key].as_str().is_some_and(|s| s.contains(expected)))
            })
            .count();
        assert!(count > 0, "expected {role} with {expected} in {nodes:?}");
        count
    }

    fn click(&mut self, selector: &'static str) {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
        let at = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"))
            .center();
        self.cx.simulate_click(at, Default::default());
        self.cx.run_until_parked();
    }

    fn right_click(&mut self, selector: &'static str) {
        let at = self.cx.debug_bounds(selector).unwrap().center();
        self.cx
            .simulate_mouse_down(at, gpui::MouseButton::Right, Default::default());
        self.cx
            .simulate_mouse_up(at, gpui::MouseButton::Right, Default::default());
        self.cx.run_until_parked();
    }

    fn shows_hand(&mut self, selector: &'static str) -> bool {
        let at = self.cx.debug_bounds(selector).unwrap().center();
        self.cx.simulate_mouse_move(at, None, Default::default());
        self.cx.cx.read(|app| {
            app.debug_state()["windows"][0]["cursor_style"]
                == serde_json::json!(gpui::CursorStyle::PointingHand)
        })
    }

    fn tab_to(&mut self, matches: impl Fn(&str) -> bool) {
        self.cx.simulate_accessibility_activation();
        for _ in 0..40 {
            self.cx.simulate_keystrokes("tab");
            self.cx.run_until_parked();
            if self.cx.update(|window, _| {
                let tree: serde_json::Value =
                    serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                tree["gpui_focus"].as_str().is_some_and(|id| {
                    tree["nodes"][id]["aria"]["label"]
                        .as_str()
                        .is_some_and(&matches)
                })
            }) {
                return;
            }
        }
        panic!("Tab did not reach the requested control");
    }

    fn press_enter(&mut self) {
        // simulate_keystrokes only sends key-down. Buttons activate on release.
        self.cx.simulate_keystrokes("enter");
        self.cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        self.cx.run_until_parked();
    }

    fn edit_message(&mut self, id: i64, text: &str) {
        let edit: &'static str = format!("edit-{id}").leak();
        let at = self.cx.debug_bounds(edit).unwrap().center();
        self.cx.simulate_mouse_move(at, None, Default::default());
        self.click(edit);
        self.cx.dispatch_action(gpui_component::input::SelectAll);
        self.cx
            .write_to_clipboard(gpui::ClipboardItem::new_string(text.into()));
        self.cx.dispatch_action(gpui_component::input::Paste);
    }

    fn sounds(
        &mut self,
        voice: &Entity<ripcord_desktop::voice::Voice>,
    ) -> (gpui::Subscription, std::sync::mpsc::Receiver<Sound>) {
        let (tx, cues) = std::sync::mpsc::channel();
        let subscription = self.cx.update(|_, cx| {
            cx.subscribe(voice, move |_, sound: &Sound, _| {
                tx.send(*sound).unwrap();
            })
        });
        (subscription, cues)
    }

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

    /// Server step, then Create account for the new `identity`, ending on
    /// the step after it.
    fn sign_in(&mut self, identity: &str) -> Entity<ConnectView> {
        self.sign_in_at(&url(), identity)
    }

    fn sign_in_at(&mut self, server: &str, identity: &str) -> Entity<ConnectView> {
        self.enter(server, identity, true)
    }

    /// Server step, then Sign in as the existing `identity`.
    fn sign_in_again(&mut self, identity: &str) -> Entity<ConnectView> {
        self.enter(&url(), identity, false)
    }

    fn enter(&mut self, server: &str, identity: &str, register: bool) -> Entity<ConnectView> {
        let view = self.credentials(server, identity, register);
        self.submit(&view);
        view
    }

    fn credentials(&mut self, server: &str, identity: &str, register: bool) -> Entity<ConnectView> {
        let view = self.connect_view();
        self.type_into(|v| &v.url, &view, server);
        self.submit(&view);
        let v = view.clone();
        self.wait_until("the login step", |cx| {
            cx.update(|_, cx| v.read(cx).step() == "login")
        });
        self.cx
            .update(|_, cx| view.update(cx, |view, cx| view.set_register(register, cx)));
        self.type_into(|v| &v.identity, &view, identity);
        self.type_into(|v| &v.password, &view, &PASSWORD);
        view
    }
}

/// The authenticator code for `secret`, `offset_steps` 30-second steps from
/// now. The server takes each code once, from the current step or one
/// either side, so each use needs a different step.
fn totp_code(secret: &str, offset_steps: i64) -> String {
    let totp = totp_rs::Builder::new()
        .with_secret(totp_rs::Secret::try_from_base32(secret).unwrap())
        .build()
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    totp.generate((now + offset_steps * 30) as u64).to_string()
}

fn register(
    auth: &Auth,
    rt: &tokio::runtime::Runtime,
    identity: &str,
) -> ripcord_client::protocol::Tokens {
    let request = LoginRequest {
        identity: identity.into(),
        password: PASSWORD.clone(),
        ..Default::default()
    };
    match rt.block_on(auth.login(&request)).unwrap() {
        LoginResponse::Ok(tokens) => tokens,
        other => panic!("expected tokens, got {other:?}"),
    }
}

// Exercise the desktop dependency graph: LiveKit and HTTP bring different
// Rustls providers. An ambiguous provider used to panic on the first WSS dial.
#[tokio::test]
async fn chat_starts_with_tls_and_rejects_a_plaintext_peer() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let auth = Auth::new(&listener.local_addr().unwrap().to_string());
    let peer = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), 0x16); // TLS handshake
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
    });
    assert!(matches!(
        auth.connect("fixture").await,
        Err(ripcord_client::Error::WebSocket(_))
    ));
    tokio::time::timeout(WAIT, peer).await.unwrap().unwrap();
}

#[test]
fn an_old_http_session_returns_to_sign_in_without_retargeting_the_tokens() {
    let dir = Arc::new(TempDir(
        std::env::temp_dir().join(unique("ripcord-insecure-")),
    ));
    std::fs::create_dir_all(&dir.0).unwrap();
    let address = "http://old.invalid:4992";
    let tokens = Tokens {
        token: "dummy-access".into(),
        refresh_token: "dummy-refresh".into(),
    };
    std::fs::write(
        dir.0.join("session.json"),
        serde_json::to_vec(&serde_json::json!({"serverUrl": address, "tokens": tokens})).unwrap(),
    )
    .unwrap();
    let mut h = open_app_in(dir, Arc::new(TestVault::default()));
    let view = h.connect_view();
    h.cx.update(|_, cx| assert!(view.read(cx).error().unwrap().contains("HTTPS")));
    let (saved, pair) = h.store().restore().unwrap().unwrap();
    assert_eq!(saved.server_url, address);
    assert_eq!(pair, tokens);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn sign_in_and_create_account_are_separate_choices() {
    let mut h = open_app();
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(760.)));
    let identity = unique("Tess");
    let click = |h: &mut Harness, selector: &'static str| {
        let at = h.cx.debug_bounds(selector).unwrap().center();
        h.cx.simulate_click(at, Default::default());
        h.cx.run_until_parked();
    };
    let failed = |h: &mut Harness, view: &Entity<ConnectView>, what: &str| {
        let v = view.clone();
        h.wait_until(what, |cx| {
            cx.update(|_, cx| !v.read(cx).is_busy() && v.read(cx).error().is_some())
        });
        assert_eq!(h.cx.update(|_, cx| view.read(cx).step()), "login");
    };

    // Sign in with an unknown username is refused without creating it.
    let view = h.sign_in_again(&identity);
    failed(&mut h, &view, "the unknown-username error");
    assert!(h.shows_hand("change-server"));
    h.cx.simulate_accessibility_activation();
    h.accessible("Label", ripcord_client::TRUST_NOTICE);
    h.accessible("Label", &url());
    assert!(h.cx.update(|_, cx| view.read(cx).has_choice()));
    let rt = tokio();
    let sign_in = LoginRequest {
        identity: identity.clone(),
        password: PASSWORD.clone(),
        mode: Some(LoginMode::SignIn),
        ..Default::default()
    };
    assert!(matches!(
        rt.block_on(Auth::new(&url()).login(&sign_in)),
        Err(ripcord_client::Error::Api(body)) if body.code == ErrorCode::NotFound
    ));

    // The error offers Create account, which then creates it.
    click(&mut h, "switch-mode");
    let display = h.cx.update(|_, cx| view.read(cx).display_name.clone());
    let name = |h: &mut Harness| h.cx.update(|_, cx| display.read(cx).value().to_string());
    assert_eq!(name(&mut h), identity);
    h.type_into(|v| &v.identity, &view, "021-555-0199");
    assert_eq!(name(&mut h), "RipcordUser");
    h.type_into(|v| &v.identity, &view, "River01");
    assert_eq!(name(&mut h), "River01");
    // Use real input: set_value deliberately doesn't emit an edit event.
    h.cx.update(|window, cx| display.update(cx, |i, cx| i.focus(window, cx)));
    h.cx.run_until_parked();
    h.cx.dispatch_action(gpui_component::input::SelectAll);
    h.cx.simulate_input("River");
    h.cx.run_until_parked();
    // A temporary match with the edited name must not restart suggestions.
    h.type_into(|v| &v.identity, &view, "River");
    h.type_into(|v| &v.identity, &view, "River02");
    assert_eq!(name(&mut h), "River");
    h.type_into(|v| &v.identity, &view, &identity);
    h.submit(&view);
    let chat = h.chat_view();
    let id = h.cx.update(|_, cx| chat.read(cx).state.me.id);
    h.click("open-settings");
    assert!(h.cx.debug_bounds("sign-out-everywhere").is_none());
    h.click("sign-out");
    h.connect_view();
    assert!(h.store().restore().unwrap().is_none());

    // Create account with a taken username is refused; Sign in then works.
    let view = h.sign_in(&identity.to_uppercase());
    failed(&mut h, &view, "the taken-username error");
    click(&mut h, "mode-sign-in");
    h.submit(&view);
    let chat = h.chat_view();
    h.cx.update(|_, cx| {
        let state = &chat.read(cx).state;
        assert_eq!(state.me.id, id);
        assert_eq!(state.me.identity, identity);
        assert_eq!(state.members[&id].name, "River");
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn private_signup_and_legacy_case_collisions() {
    let mut h = open_app();
    let address = format!("{}@example.org", unique("tess"));
    let view = h.credentials(&url(), &address, true);
    assert_eq!(
        h.cx.update(|_, cx| view.read(cx).display_name.read(cx).value().to_string()),
        "RipcordUser"
    );
    h.submit(&view);
    let chat = h.chat_view();
    h.cx.update(|_, cx| assert_eq!(chat.read(cx).state.my_member().unwrap().name, "RipcordUser"));

    // Try the other account's valid password as well as an ambiguous spelling.
    for (identity, password, expected) in [
        ("ALEX", "Alex-password", None),
        ("Alex", "alex-password", None),
        ("Alex", "Alex-password", Some("River")),
        ("alex", "alex-password", Some("Brook")),
    ] {
        let mut h = open_app();
        let view = h.credentials(&url(), identity, false);
        h.type_into(|v| &v.password, &view, password);
        h.submit(&view);
        if let Some(name) = expected {
            let chat = h.chat_view();
            h.cx.update(|_, cx| {
                let state = &chat.read(cx).state;
                assert_eq!(state.me.identity, identity);
                assert_eq!(state.my_member().unwrap().name, name);
            });
        } else {
            h.wait_until("refused login", |cx| {
                cx.update(|_, cx| view.read(cx).error().is_some())
            });
        }
    }
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn automatic_idle_follows_system_input_across_sessions_and_reconnects() {
    use ripcord_client::protocol::{
        PresenceStatus::{Away, Idle, Online},
        methods::{SetStatus, SetStatusParams},
    };

    let mut host = OwnServer::start();
    let mut h = open_app();
    let (input, elapsed) = tokio::sync::watch::channel(Duration::ZERO);
    h.cx.update(|_, cx| cx.set_global(ripcord_desktop::idle::FakeIdle(elapsed)));
    h.sign_in_at(&host.url(), &unique("idle"));
    let chat = h.chat_view();
    let client = h.cx.update(|_, cx| chat.read(cx).client.clone());
    let rt = tokio();
    let sample = |h: &mut Harness, inactive, advance| {
        input.send_replace(Duration::from_secs(inactive));
        h.cx.executor().advance_clock(Duration::from_secs(advance));
        h.cx.run_until_parked();
        // An empty profile update returns the server's member snapshot after
        // any report queued on this socket, even when presence didn't change.
        let member = rt
            .block_on(client.request::<UpdateProfile>(UpdateProfileParams::default()))
            .unwrap();
        h.cx.run_until_parked();
        member.status
    };

    h.cx.deactivate_window();
    assert_eq!(sample(&mut h, 1, 600), Online);
    assert_eq!(sample(&mut h, 299, 298), Online);
    assert_eq!(sample(&mut h, 300, 2), Idle);

    let generation = client.generation();
    host.stop();
    host.run();
    h.wait_until("fresh connection", |_| {
        client.generation() > generation && client.status() == Status::Connected
    });
    assert_eq!(sample(&mut h, 302, 2), Idle);

    let auth = Auth::new(&host.url());
    let (other, _, _events) = rt.block_on(auth.connect(&client.tokens().token)).unwrap();
    h.wait_until("active on another device", |_| {
        client.state().my_member().unwrap().status == Online
    });
    assert_eq!(sample(&mut h, 362, 60), Online);
    // Manual Online resets both sockets without changing the visible status.
    let set = |status, auto| {
        rt.block_on(other.request::<SetStatus>(SetStatusParams { status, auto }))
            .unwrap()
            .status
    };
    assert_eq!(set(Online, false), Online);
    assert_eq!(set(Away, true), Online);
    assert_eq!(sample(&mut h, 372, 10), Online);
    assert_eq!(sample(&mut h, 422, 50), Idle);
    assert_eq!(sample(&mut h, 0, 2), Online);

    assert_eq!(sample(&mut h, 300, 300), Idle);
    assert_eq!(set(Away, false), Away);
    assert_eq!(sample(&mut h, 0, 2), Away);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn sign_in_pick_a_channel_and_see_presence() {
    let host = OwnServer::start();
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
    h.sign_in_at(&host.url(), &identity);
    let chat = h.chat_view();

    // The session is saved, so the tokens can be reused at the next launch.
    let (saved, tokens) = h.store().restore().unwrap().unwrap();
    assert_eq!(saved.server_url, host.url());
    assert!(h.cx.update(|_, cx| chat.read(cx).client.tokens() == tokens));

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
    let auth = Auth::new(&host.url());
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

    // Opening our own profile leaves chat in place until we choose Edit profile.
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(760.)));
    h.cx.run_until_parked();

    // A wide window shows the member rail until the Users button hides it.
    let users = h.cx.debug_bounds("members-button").unwrap().center();
    assert!(h.cx.debug_bounds("my-member-row").is_some());
    h.cx.simulate_click(users, Default::default());
    h.cx.run_until_parked();
    assert!(!h.cx.update(|_, cx| chat.read(cx).members_open));
    assert!(h.cx.debug_bounds("my-member-row").is_none());
    // A narrow window still opens the sheet, and keeps the wide choice.
    h.cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(760.)));
    h.cx.run_until_parked();
    let users = h.cx.debug_bounds("members-button").unwrap().center();
    h.cx.simulate_click(users, Default::default());
    h.cx.run_until_parked();
    assert!(h.cx.update(|window, cx| window.has_active_sheet(cx)));
    assert!(h.cx.debug_bounds("my-member-row").is_some());
    h.cx.update(|window, cx| window.close_sheet(cx));
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(760.)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("my-member-row").is_none());
    let users = h.cx.debug_bounds("members-button").unwrap().center();
    h.cx.simulate_click(users, Default::default());
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| chat.read(cx).members_open));
    assert!(h.cx.debug_bounds("my-member-row").is_some());

    // The Offline group collapses and expands on its own.
    let bob_row: &'static str = format!("member-{bob_id}").leak();
    assert!(h.cx.debug_bounds(bob_row).is_some());
    let offline = h.cx.debug_bounds("offline-toggle").unwrap().center();
    h.cx.simulate_click(offline, Default::default());
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds(bob_row).is_none());
    assert!(h.cx.debug_bounds("my-member-row").is_some());
    h.cx.simulate_click(offline, Default::default());
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds(bob_row).is_some());

    let me = h.cx.debug_bounds("my-member-row").unwrap().center();
    h.cx.simulate_click(me, Default::default());
    h.cx.run_until_parked();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(h.cx.update(|_, cx| chat.read(cx).settings.is_none()));
    assert!(h.cx.debug_bounds("profile-action").is_some());
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("profile-action").is_none());

    h.cx.simulate_click(me, Default::default());
    h.cx.run_until_parked();
    let edit = h.cx.debug_bounds("profile-action").unwrap().center();
    h.cx.simulate_click(edit, Default::default());
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    assert_eq!(h.cx.update(|_, cx| settings.read(cx).page), Page::Account);
    assert_eq!(
        h.cx.update(|_, cx| settings.read(cx).pages()),
        [
            Page::Account,
            Page::Appearance,
            Page::Voice,
            Page::Server,
            #[cfg(debug_assertions)]
            Page::Library,
        ]
    );
    assert!(h.cx.debug_bounds("page-Roles").is_none());

    // Device changes are live. Shortcuts and the delay form one draft.
    let click = |cx: &mut VisualTestContext, selector| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };
    click(h.cx, "page-Voice & video");
    h.wait_until("the device menus", |cx| {
        cx.debug_bounds("voice-input").is_some() && cx.debug_bounds("voice-output").is_some()
    });
    let voice = h.cx.update(|_, cx| chat.read(cx).voice.clone());
    let advanced = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| voice.read(cx).prefs.advanced_noise_suppression)
    };
    assert!(!advanced(h.cx));
    let toggle_suppression = |cx: &mut VisualTestContext, enabled| {
        click(cx, "advanced-noise-suppression");
        assert_eq!(advanced(cx), enabled);
        assert_eq!(
            ripcord_desktop::voice::Prefs::load(&h._dir.0).advanced_noise_suppression,
            enabled
        );
    };
    toggle_suppression(h.cx, true);
    if ripcord_desktop::media::ptt::SUPPORTED {
        // Keep the complete shortcut editor below the processing controls in view.
        h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(1100.)));
        h.cx.run_until_parked();
        let record = |cx: &mut VisualTestContext, selector, chord: &str| {
            click(cx, selector);
            cx.simulate_keystrokes(chord);
            cx.run_until_parked();
        };
        let delay = |cx: &mut VisualTestContext, delay: &str| {
            cx.update(|w, cx| {
                let input = settings.read(cx).inputs.push_release_delay.clone();
                input.update(cx, |i, cx| i.set_value(delay.to_owned(), w, cx));
            });
        };
        assert!(h.cx.debug_bounds("save-voice-keys").is_none());
        let number = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                settings
                    .read(cx)
                    .inputs
                    .push_release_delay
                    .read(cx)
                    .value()
                    .to_string()
            })
        };
        click(h.cx, "delay-slider");
        assert_eq!(number(h.cx), "500");
        for (key, expected) in [
            ("home", "0"),
            ("right", "1"),
            ("pageup", "101"),
            ("end", "2000"),
            ("pagedown", "1900"),
        ] {
            h.cx.simulate_keystrokes(key);
            h.cx.run_until_parked();
            assert_eq!(number(h.cx), expected, "{key}");
        }
        click(h.cx, "delay-number");
        delay(h.cx, "27");
        h.cx.simulate_keystrokes("enter");
        h.cx.run_until_parked();
        delay(h.cx, "2001");
        h.cx.simulate_keystrokes("enter");
        h.cx.run_until_parked();
        assert_eq!(number(h.cx), "27");
        assert!(h.cx.debug_bounds("delay-error").is_some());
        click(h.cx, "page-Appearance");
        click(h.cx, "page-Voice & video");
        assert!(h.cx.debug_bounds("delay-error").is_none());
        assert_eq!(number(h.cx), "27");
        click(h.cx, "delay-number");
        delay(h.cx, "42");
        h.cx.simulate_keystrokes("escape");
        h.cx.run_until_parked();
        assert_eq!(number(h.cx), "27");
        assert!(h.cx.debug_bounds("delay-error").is_none());
        record(h.cx, "record-talk", "f13");
        delay(h.cx, "0");
        click(h.cx, "cancel-voice-keys");
        assert!(h.cx.debug_bounds("save-voice-keys").is_none());
        h.cx.update(|_, cx| {
            let inputs = &settings.read(cx).inputs;
            assert_eq!(inputs.push_release_delay.read(cx).value().as_str(), "20");
        });
        record(h.cx, "record-talk", "ctrl-shift-v");
        for (mute, ms) in [("ctrl-shift-v", "125"), ("f14", "2001")] {
            record(h.cx, "record-mute", mute);
            click(h.cx, "delay-number");
            delay(h.cx, ms);
            click(h.cx, "save-voice-keys");
            assert!(h.cx.debug_bounds("save-voice-keys").is_some());
            assert!(h.cx.update(|_, cx| voice.read(cx).prefs.push_to_talk.is_none()));
        }
        record(h.cx, "record-talk", "escape");
        delay(h.cx, "125");
        click(h.cx, "save-voice-keys");
        assert!(h.cx.debug_bounds("save-voice-keys").is_none());
        let saved = ripcord_desktop::voice::Prefs::load(&h._dir.0);
        assert_eq!(saved.push_to_talk.as_deref(), Some("Control+Shift+KeyV"));
        assert_eq!(saved.push_to_mute.as_deref(), Some("F14"));
        assert_eq!(saved.push_release_delay_ms, 125);
        click(h.cx, "clear-talk");
        delay(h.cx, "0");
        click(h.cx, "save-voice-keys");
        let saved = ripcord_desktop::voice::Prefs::load(&h._dir.0);
        assert_eq!(saved.push_to_talk, None);
        assert_eq!(saved.push_to_mute.as_deref(), Some("F14"));
        assert_eq!(saved.push_release_delay_ms, 0);
        assert!(saved.advanced_noise_suppression);
    }
    toggle_suppression(h.cx, false);

    // Escape still works after switching away from a focused field.
    let name = h.cx.update(|_, cx| settings.read(cx).inputs.name.clone());
    h.cx.update(|window, cx| name.update(cx, |i, cx| i.focus(window, cx)));
    h.cx.run_until_parked();
    let overview = h.cx.debug_bounds("page-Overview").unwrap().center();
    h.cx.simulate_click(overview, Default::default());
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| settings.read(cx).page), Page::Server);
    for action in ["manage-access", "open-invites", "save-server"] {
        assert!(h.cx.debug_bounds(action).is_none(), "{action}");
    }
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| chat.read(cx).settings.is_none()));
    assert_eq!(
        h.cx.update(|_, cx| chat.read(cx).selected),
        Some(text_channels[1])
    );

    // Signing out forgets the session and returns to sign-in.
    h.cx.update(|_, cx| chat.update(cx, |chat, cx| chat.sign_out(cx)));
    h.connect_view();
    assert!(h.store().restore().unwrap().is_none());
    assert!(h.vault.entries.lock().unwrap().is_empty());
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn windows_caption_shares_the_chat_header_and_receives_presses_with_overlays_open() {
    use gpui::{MouseButton, point, px, size};
    use gpui_component::GlobalState;

    let mut h = open_app();
    assert!(h.cx.debug_bounds("window-caption").is_none());
    h.use_windows_frame();
    h.cx.simulate_resize(size(px(640.), px(360.)));
    h.cx.simulate_accessibility_activation();
    h.cx.run_until_parked();
    let bar = h.cx.debug_bounds("window-caption").unwrap();
    assert_eq!(bar.size, size(px(640.), px(32.)));
    let brand = h.cx.debug_bounds("caption-brand").unwrap();
    assert_eq!(brand.left(), bar.left() + px(16.));
    assert_eq!(brand.center().y, bar.center().y);
    let tree: serde_json::Value = h
        .cx
        .update(|window, _| serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap());
    for name in ["Minimize", "Maximize", "Close"] {
        assert!(
            tree["nodes"].as_object().unwrap().values().any(|node| {
                let aria = &node["aria"];
                aria["role"] == "Button"
                    && aria["label"] == name
                    && aria["on_action"] == serde_json::json!(["Click"])
            }),
            "missing invokable {name}"
        );
    }
    let server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let mut tokens = register(&auth, &rt, "bob");
    let bob = rt
        .block_on(Client::connect(auth.clone(), &mut tokens))
        .unwrap();
    let peer = bob.state().me.id;
    rt.block_on(bob.request::<UpdateProfile>(UpdateProfileParams {
        bio: Some("A tall profile\n".repeat(10)),
        ..Default::default()
    }))
    .unwrap();
    register(&auth, &rt, "carol");
    h.sign_in_at(&server.url(), "alice");
    let chat = h.chat_view();
    let pane = h.cx.debug_bounds("conversation").unwrap();
    let server_header = h.cx.debug_bounds("server-header").unwrap();
    let controls = h.cx.debug_bounds("window-caption").unwrap();
    let members = h.cx.debug_bounds("members-button").unwrap();
    assert!(h.cx.debug_bounds("caption-brand").is_none());
    assert_eq!((pane.top(), pane.bottom()), (px(0.), px(360.)));
    assert_eq!(server_header.bottom(), px(48.));
    assert_eq!(
        h.cx.debug_bounds("chat-pane").unwrap().top(),
        server_header.bottom()
    );
    assert_eq!(controls.right(), pane.right());
    assert!((members.center().y - controls.center().y).abs() <= px(1.));
    assert!(members.right() < controls.left());
    let settings = h.cx.debug_bounds("open-settings").unwrap();
    for id in ["voice-mute", "voice-deafen"] {
        let button = h.cx.debug_bounds(id).unwrap();
        assert_eq!(button.size, settings.size);
        assert_eq!(button.center().y, settings.center().y);
    }
    for id in [
        "voice-mute",
        "voice-deafen",
        "open-settings",
        "members-button",
        "new-message",
    ] {
        let at = h.cx.debug_bounds(id).unwrap().center();
        h.cx.simulate_mouse_move(at, None, Default::default());
        h.cx.run_until_parked();
        h.cx.read(|cx| {
            assert_eq!(
                cx.debug_state()["windows"][0]["cursor_style"],
                serde_json::json!(gpui::CursorStyle::PointingHand),
                "hovering {id}"
            );
        });
    }

    // The test platform has no OS hit tests. The caption suppresses text selection
    // on mouse down, which tells us the press reached it through the overlay.
    let press_caption = |cx: &mut VisualTestContext| {
        let minimize = cx.debug_bounds("caption-Minimize").unwrap();
        assert_eq!(minimize.size.width, px(46.));
        let at = minimize.center();
        cx.update(|_, cx| GlobalState::reset_text_selection_suppression(cx));
        cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
        assert!(cx.update(|_, cx| GlobalState::is_text_selection_suppressed(cx)));
        cx.simulate_mouse_up(at, MouseButton::Left, Default::default());
    };
    h.click("members-button");
    press_caption(h.cx);
    assert!(h.cx.update(|window, cx| window.has_active_sheet(cx)));
    h.click(format!("member-{peer}").leak());
    let close = h.cx.debug_bounds("close-profile").unwrap();
    assert!(close.top() >= bar.bottom(), "{close:?}");
    h.click("close-profile");
    assert!(h.cx.debug_bounds("close-profile").is_none());
    h.cx.simulate_keystrokes("escape");
    h.click("new-message");
    let dialog = h.cx.debug_bounds("dialog-0").unwrap();
    assert!(
        dialog.top() >= bar.bottom() && dialog.bottom() <= px(360.),
        "{dialog:?}"
    );
    press_caption(h.cx);
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("escape");
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));

    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.message_peer(peer, window, cx)));
    h.cx.run_until_parked();
    assert!(
        h.cx.debug_bounds("direct-details").unwrap().right()
            <= h.cx.debug_bounds("members-button").unwrap().left()
    );
    h.click("members-button");
    assert_eq!(h.cx.debug_bounds("window-caption").unwrap(), controls);
    assert!(h.cx.update(|window, cx| window.has_active_sheet(cx)));
    press_caption(h.cx);
    h.cx.simulate_keystrokes("escape");
    h.click("direct-details");
    h.click("start-new-group");
    h.cx.simulate_keystrokes("enter tab tab");
    h.cx.simulate_input("Saturday");
    let dialog = h.cx.debug_bounds("dialog-0").unwrap();
    let at = point(dialog.center().x, dialog.top() + px(75.));
    h.cx.simulate_mouse_move(at, None, Default::default());
    h.cx.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-400.))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    h.cx.run_until_parked();
    let confirm = h.cx.debug_bounds("confirm-recipients").unwrap();
    assert!(
        confirm.bottom() <= dialog.bottom(),
        "{confirm:?} in {dialog:?}"
    );
    h.click("confirm-recipients");
    h.wait_until("named group", |cx| {
        cx.update(|_, cx| {
            chat.read(cx)
                .state
                .directs
                .values()
                .any(|d| d.name.as_deref() == Some("Saturday"))
        })
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn zoomed_chat_keeps_titles_and_keyboard_suggestions_visible() {
    use gpui::{px, size};
    let server = OwnServer::start();
    let auth = Auth::new(&server.url());
    let rt = tokio();
    for name in ["alex", "ben", "casey", "drew", "emily", "faye"] {
        register(&auth, &rt, name);
    }
    let dir = Arc::new(TempDir(std::env::temp_dir().join(unique("zoomed-chat-"))));
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(dir.0.join("zoom-percent"), "150").unwrap();
    let mut h = open_app_in(dir, Arc::new(TestVault::default()));
    h.use_windows_frame();
    h.sign_in_at(&server.url(), "maya");
    let chat = h.chat_view();
    h.cx.simulate_scale_factor_change(1.25);
    h.cx.simulate_resize(size(px(1024.), px(900.)));
    let composer = h.cx.update(|_, cx| chat.read(cx).composer.clone());
    h.cx.update(|w, cx| composer.update(cx, |c, cx| c.insert("@", w, cx)));
    h.cx.run_until_parked();
    h.cx.simulate_keystrokes("up");
    h.cx.run_until_parked();
    h.cx.simulate_resize(size(px(640.), px(480.)));
    h.cx.run_until_parked();
    let caption = h.cx.debug_bounds("window-caption").unwrap();
    let pane = h.cx.debug_bounds("chat-pane").unwrap();
    let title = h.cx.debug_bounds("channel-title").unwrap();
    assert_eq!(caption.size, size(px(640.), px(32.)));
    assert!(title.top() >= caption.bottom() && title.size.width > px(80.));
    assert!(title.right() < h.cx.debug_bounds("members-button").unwrap().left());
    let menu = h.cx.debug_bounds("suggestions").unwrap();
    assert!(
        menu.left() >= pane.left() && menu.right() <= pane.right(),
        "{menu:?} in {pane:?}"
    );
    assert!(
        menu.top() >= pane.top()
            && menu.bottom() <= h.cx.debug_bounds("composer-bar").unwrap().top(),
        "{menu:?} in {pane:?}"
    );
    let last = h.cx.debug_bounds("completion-7").unwrap();
    assert!(
        last.top() >= menu.top() && last.bottom() <= menu.bottom(),
        "{last:?} in {menu:?}"
    );
    h.cx.simulate_keystrokes("down");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("completion-0").unwrap().top() >= menu.top());
    h.cx.simulate_event(gpui::ScrollEvent {
        position: menu.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-500.))),
        ..Default::default()
    });
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("completion-7").unwrap().bottom() <= menu.bottom());
    h.cx.simulate_keystrokes("up");
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| composer.read(cx).wire(cx).starts_with("<@")));

    // A full draft and attachments must leave space to read the conversation.
    let path = h._dir.0.join("notes.txt");
    std::fs::write(&path, "Notes").unwrap();
    h.cx.update(|w, cx| {
        composer.update(cx, |c, cx| c.insert("\na\nb\nc\nd\ne\nf\ng", w, cx));
        chat.update(cx, |c, cx| c.attach_paths(vec![path], w, cx));
    });
    h.wait_until("attachment", |cx| {
        cx.debug_bounds("remove-pending-0").is_some()
    });
    let history = h.cx.debug_bounds("chat-history").unwrap();
    assert!(history.size.height >= px(80.));
    assert!(history.bottom() <= h.cx.debug_bounds("remove-pending-0").unwrap().top());
    assert!(h.cx.debug_bounds("composer-bar").unwrap().bottom() <= pane.bottom());

    let (owner, peer, drew) = h.cx.update(|_, cx| {
        let members = &chat.read(cx).state.members;
        let id = |name: &str| members.values().find(|m| m.name == name).unwrap().id;
        (id("owner"), id("alex"), id("drew"))
    });
    // A separate caption shortens the drawer even on a width-only resize.
    h.cx.simulate_resize(size(px(900.), px(513.)));
    h.click("members-button");
    let row = h.cx.debug_bounds(format!("member-{drew}").leak()).unwrap();
    h.cx.simulate_click(
        gpui::point(row.center().x, row.top() + px(10.)),
        Default::default(),
    );
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("profile-message").is_some());
    h.cx.simulate_resize(size(px(640.), px(513.)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("profile-message").is_some());
    h.cx.simulate_keystrokes("escape escape");
    h.cx.simulate_resize(size(px(640.), px(480.)));

    // Offscreen members don't render until scrolling or Tab brings them into view.
    let owner_row: &'static str = format!("member-{owner}").leak();
    h.click("members-button");
    assert!(h.cx.debug_bounds(owner_row).is_none());
    let position = h.cx.debug_bounds("offline-toggle").unwrap().center();
    h.cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-600.))),
        ..Default::default()
    });
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds(owner_row).unwrap().bottom() <= px(480.));
    h.click(owner_row);
    assert!(h.cx.debug_bounds("profile-message").is_some());
    h.cx.simulate_keystrokes("escape escape");
    h.cx.simulate_resize(size(px(1440.), px(480.)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds(owner_row).is_none());
    h.tab_to(|label| label == "owner, Offline");
    assert!(h.cx.debug_bounds(owner_row).unwrap().bottom() <= px(480.));

    // Keep the active member mounted when the viewport shrinks or presence
    // moves them to the opposite end of the list.
    h.press_enter();
    assert!(h.cx.debug_bounds("profile-message").is_some());
    h.cx.simulate_resize(size(px(1440.), px(900.)));
    h.cx.run_until_parked();
    h.cx.simulate_resize(size(px(1440.), px(480.)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("profile-message").is_some());
    let tokens = register(&auth, &rt, "owner");
    let (other, _, _events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
    h.wait_until("owner online", |cx| {
        cx.update(|_, cx| chat.read(cx).state.members[&owner].status == PresenceStatus::Online)
    });
    assert!(h.cx.debug_bounds("profile-message").is_some());
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("profile-message").is_none());
    drop(other);
    h.wait_until("owner offline", |cx| {
        cx.update(|_, cx| chat.read(cx).state.members[&owner].status == PresenceStatus::Offline)
    });
    h.press_enter();
    assert!(h.cx.debug_bounds("profile-message").is_some());
    h.cx.simulate_keystrokes("escape");

    h.cx.simulate_resize(size(px(640.), px(480.)));
    h.cx.update(|w, cx| chat.update(cx, |c, cx| c.message_peer(peer, w, cx)));
    h.click("members-button");
    assert_eq!(h.cx.debug_bounds("window-caption").unwrap(), caption);
    assert!(h.cx.debug_bounds("direct-details").unwrap().top() >= caption.bottom());
    h.cx.simulate_keystrokes("escape");
    h.cx.simulate_resize(size(px(1100.), px(480.)));
    h.cx.run_until_parked();
    assert_eq!(h.cx.debug_bounds("conversation").unwrap().top(), px(0.));
    assert!(
        h.cx.debug_bounds("members-button").unwrap().right()
            < h.cx.debug_bounds("window-caption").unwrap().left()
    );
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn resizing_navigation_preserves_chat_space_and_survives_relaunch() {
    use gpui::{MouseButton, point, px, size};
    // The shared server accumulates tab stops as other flows add channels and members.
    let server = OwnServer::start();
    let mut h = open_app();
    h.sign_in_at(&server.url(), "max");
    h.chat_view();
    let layout = |h: &mut Harness, width, left, chat| {
        h.cx.simulate_resize(size(px(width), px(560.)));
        h.cx.run_until_parked();
        let pane = h.cx.debug_bounds("chat-pane").unwrap();
        assert_eq!((pane.origin.x, pane.size.width), (px(left), px(chat)));
        let rail = h.cx.debug_bounds("members-rail");
        assert_eq!(
            rail.map(|b| b.size.width).unwrap_or_default(),
            px(width - left - chat)
        );
        if let Some(rail) = rail {
            assert_eq!(rail.left(), pane.right());
        }
        let account = h.cx.debug_bounds("account-panel").unwrap();
        assert_eq!((account.size.height, account.bottom()), (px(52.), px(548.)));
        assert!(account.contains(&h.cx.debug_bounds("open-settings").unwrap().center()));
    };
    let drag = |h: &mut Harness, from, target| {
        let start = point(px(from), px(100.));
        let end = point(px(target), start.y);
        h.cx.simulate_mouse_move(start, None, Default::default());
        h.cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
        for at in [point(start.x + px(10.), start.y), end] {
            h.cx.simulate_mouse_move(at, Some(MouseButton::Left), Default::default());
            h.cx.run_until_parked();
        }
        h.cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
        h.cx.run_until_parked();
    };
    let reset = |h: &mut Harness, x| {
        let position = point(px(x), px(100.));
        h.cx.simulate_mouse_move(position, None, Default::default());
        h.cx.simulate_event(gpui::MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count: 2,
            ..Default::default()
        });
        h.cx.simulate_event(gpui::MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count: 2,
            ..Default::default()
        });
        h.cx.run_until_parked();
    };
    layout(&mut h, 839., 248., 591.);
    layout(&mut h, 840., 220., 440.);
    layout(&mut h, 911., 248., 440.);
    // In a short viewport both sidebar tracks should work without a wheel.
    h.cx.simulate_resize(size(px(912.), px(210.)));
    h.cx.run_until_parked();
    let pane = h.cx.debug_bounds("chat-pane").unwrap();
    let account = h.cx.debug_bounds("account-panel").unwrap();
    let rail = h.cx.debug_bounds("members-rail").unwrap();
    for (row, edge) in [
        ("channel-1", point(pane.left(), account.top())),
        ("my-member-row", rail.bottom_right()),
    ] {
        let top = h.cx.debug_bounds(row).unwrap().top();
        h.cx.simulate_click(edge - point(px(7.), px(14.)), Default::default());
        h.cx.run_until_parked();
        assert!(h.cx.debug_bounds(row).unwrap().top() < top, "{row}");
    }
    layout(&mut h, 912., 248., 440.);
    assert_eq!(h.cx.debug_bounds("channel-1").unwrap().size.height, px(32.));
    assert_eq!(
        h.cx.debug_bounds("my-member-row").unwrap().size.height,
        px(38.)
    );
    assert!(h.cx.debug_bounds("members-button").unwrap().left() > px(688.));
    h.cx.simulate_accessibility_activation();
    h.accessible("Button", "New message");
    h.accessible("Button", "Server members");
    h.accessible("Button", "Hide members");
    h.accessible("Splitter", "Resize channel sidebar");
    h.accessible("Splitter", "Resize members");
    h.cx.update(|window, cx| window.blur(cx));
    let focused = (0..20).any(|_| {
        h.cx.simulate_keystrokes("tab");
        h.cx.run_until_parked();
        h.cx.update(|window, _| {
            let tree: serde_json::Value =
                serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
            tree["gpui_focus"]
                .as_str()
                .is_some_and(|id| tree["nodes"][id]["aria"]["role"] == "Splitter")
        })
    });
    assert!(focused, "Tab did not reach the sidebar splitter");
    h.cx.simulate_keystrokes("right");
    layout(&mut h, 912., 256., 440.);
    h.cx.simulate_keystrokes("left");
    layout(&mut h, 912., 248., 440.);
    h.click("members-button");
    layout(&mut h, 912., 248., 664.);
    h.cx.update(|_, cx| cx.set_reduce_motion(false));
    let advance = |h: &mut Harness, millis| {
        h.cx.executor().advance_clock(Duration::from_millis(millis));
        h.cx.update(|window, _| window.refresh());
        h.cx.run_until_parked();
    };
    h.click("members-button");
    advance(&mut h, 90);
    assert_eq!(h.cx.debug_bounds("chat-pane").unwrap().size.width, px(440.));
    let halfway = h.cx.debug_bounds("members-rail").unwrap().left();
    assert!(halfway > px(688.) && halfway < px(912.));
    advance(&mut h, 90);
    layout(&mut h, 912., 248., 440.);
    h.click("members-button");
    advance(&mut h, 90);
    assert_eq!(h.cx.debug_bounds("chat-pane").unwrap().size.width, px(664.));
    let closing = h.cx.debug_bounds("members-rail").unwrap().left();
    assert!(closing > halfway && closing < px(912.));
    advance(&mut h, 90);
    layout(&mut h, 912., 248., 664.);
    h.cx.update(|_, cx| cx.set_reduce_motion(true));
    h.click("members-button");
    drag(&mut h, 246., 190.);
    layout(&mut h, 1200., 220., 756.);
    drag(&mut h, 218., 500.);
    layout(&mut h, 1200., 420., 556.);
    reset(&mut h, 418.);
    layout(&mut h, 1200., 248., 728.);
    drag(&mut h, 246., 352.);
    drag(&mut h, 978., 760.);
    layout(&mut h, 1200., 352., 488.);
    drag(&mut h, 842., 1120.);
    layout(&mut h, 1200., 352., 668.);
    reset(&mut h, 1022.);
    layout(&mut h, 1200., 352., 624.);
    drag(&mut h, 978., 900.);
    layout(&mut h, 1200., 352., 548.);
    h.click("open-settings");
    h.accessible("Splitter", "Resize settings sidebar");
    let settings_width =
        |h: &mut Harness| h.cx.debug_bounds("settings-sidebar").unwrap().size.width;
    assert_eq!(settings_width(&mut h), px(248.));
    drag(&mut h, 246., 400.);
    assert_eq!(settings_width(&mut h), px(360.));
    reset(&mut h, 358.);
    assert_eq!(settings_width(&mut h), px(248.));
    drag(&mut h, 246., 280.);
    h.cx.simulate_resize(size(px(1200.), px(480.)));
    h.click("page-Voice & video");
    h.wait_until("the device menus", |cx| {
        cx.debug_bounds("voice-input").is_some()
    });
    let sidebar = h.cx.debug_bounds("page-Voice & video").unwrap();
    let gain = h.cx.debug_bounds("automatic-gain-control").unwrap();
    assert!(gain.bottom() > px(480.));
    // The page scrollbar reveals the lower controls without moving the sidebar.
    h.cx.simulate_click(point(px(1192.), px(470.)), Default::default());
    h.cx.run_until_parked();
    assert!(
        h.cx.debug_bounds("automatic-gain-control")
            .unwrap()
            .bottom()
            <= px(480.)
    );
    assert_eq!(h.cx.debug_bounds("page-Voice & video").unwrap(), sidebar);
    h.click("back-to-chat");
    layout(&mut h, 740., 300., 440.);
    layout(&mut h, 640., 220., 420.);
    h.click("members-button");
    assert!(h.cx.update(|window, cx| window.has_active_sheet(cx)));
    assert!(h.cx.debug_bounds("my-member-row").is_some());
    let mut relaunched = h.relaunch();
    relaunched.chat_view();
    layout(&mut relaunched, 1016., 352., 440.);
    layout(&mut relaunched, 1200., 352., 548.);
    relaunched.click("open-settings");
    assert_eq!(settings_width(&mut relaunched), px(280.));
    relaunched.click("page-Appearance");
    relaunched.click("zoom-125");
    relaunched.click("apply-preview");
    assert_eq!(settings_width(&mut relaunched), px(350.));
    relaunched.click("back-to-chat");
    relaunched.cx.simulate_resize(size(px(1500.), px(760.)));
    relaunched.cx.run_until_parked();
    assert_eq!(
        relaunched.cx.debug_bounds("chat-pane").unwrap().left(),
        px(440.)
    );
    drag(&mut relaunched, 1127., 1160.);
    assert_eq!(
        relaunched
            .cx
            .debug_bounds("members-rail")
            .unwrap()
            .size
            .width,
        px(340.)
    );
}

#[test]
#[ignore = "needs a server and fake audio; run by scripts/e2e.sh"]
fn microphone_test_plays_only_locally_and_stops_before_join() {
    assert_eq!(std::env::var("RIPCORD_FAKE_AUDIO").as_deref(), Ok("1"));
    let mut h = open_app();
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(800.)));
    std::fs::create_dir_all(&h._dir.0).unwrap();
    std::fs::write(
        h._dir.0.join("voice.json"),
        br#"{"advancedNoiseSuppression":true,"pushReleaseDelayMs":85}"#,
    )
    .unwrap();
    h.sign_in(&unique("mic"));
    let chat = h.chat_view();
    let voice = h.cx.update(|_, cx| chat.read(cx).voice.clone());
    let open = |h: &mut Harness| {
        h.click("page-Voice & video");
        h.wait_until("mic controls", |cx| cx.debug_bounds("test-mic").is_some());
    };
    h.click("open-settings");
    open(&mut h);
    let prefs = h.cx.update(|_, cx| voice.read(cx).prefs.clone());
    assert!(prefs.advanced_noise_suppression && prefs.processing.noise_suppression);
    assert!(prefs.processing.echo_cancellation && prefs.processing.automatic_gain_control);
    assert!(!prefs.mirror_camera_preview);
    if ripcord_desktop::media::capture::SUPPORTED {
        h.click("mirror-camera-preview");
    }
    for selector in ["voice-input", "voice-output"] {
        h.click(selector);
        h.cx.simulate_keystrokes("down down enter");
    }
    h.click("echo-cancellation");
    h.click("noise-suppression");
    let saved = ripcord_desktop::voice::Prefs::load(&h._dir.0);
    assert_eq!(
        saved.mirror_camera_preview,
        ripcord_desktop::media::capture::SUPPORTED
    );
    assert_eq!(saved.input.as_deref(), Some("Synthetic microphone"));
    assert_eq!(saved.output.as_deref(), Some("Synthetic headphones"));
    assert_eq!(saved.push_release_delay_ms, 85);
    assert!(!saved.processing.echo_cancellation && !saved.processing.noise_suppression);
    assert!(saved.processing.automatic_gain_control && saved.advanced_noise_suppression);
    h.click("automatic-gain-control");
    let start = |h: &mut Harness| {
        h.click("test-mic");
        let meter =
            h.cx.update(|_, cx| voice.read(cx).fake_test_playback().unwrap());
        h.wait_until("processed tone at the local speakers", |_| {
            meter.lock().unwrap().loud >= 12
        });
        h.cx.update(|_, cx| {
            assert!(voice.read(cx).session.is_none());
            assert!(!voice.read(cx).transmitting());
            assert!(chat.read(cx).state.my_voice().is_none());
        });
        meter
    };
    let meter = start(&mut h);
    h.click("mute-master");
    let before = *meter.lock().unwrap();
    h.wait_until("muted local output", |_| {
        meter.lock().unwrap().chunks >= before.chunks + 20
    });
    assert!(meter.lock().unwrap().loud <= before.loud + 1);
    h.click("mute-master");
    h.click("noise-suppression");
    // The saved advanced choice resumes and removes a steady tone.
    let before = *meter.lock().unwrap();
    h.wait_until("filtered playback", |_| {
        meter.lock().unwrap().chunks >= before.chunks + 80
    });
    assert!(meter.lock().unwrap().loud < before.loud + 15);
    h.click("noise-suppression");
    let before = meter.lock().unwrap().loud;
    h.wait_until("tone returns", |_| meter.lock().unwrap().loud > before + 12);
    h.click("test-mic");
    h.wait_until("test speakers released", |_| Arc::strong_count(&meter) == 1);
    for exit in ["page-Appearance", "back-to-chat"] {
        let meter = start(&mut h);
        h.click(exit);
        h.wait_until("test closed on navigation", |_| {
            Arc::strong_count(&meter) == 1
        });
        if exit == "back-to-chat" {
            h.click("open-settings");
        }
        open(&mut h);
    }
    let meter = start(&mut h);
    h.cx.update(|window, cx| {
        let channel = chat
            .read(cx)
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .unwrap()
            .id;
        voice.update(cx, |v, cx| {
            v.mic_muted = true;
            v.join(channel, window, cx);
            assert!(!v.testing_mic());
        });
    });
    h.wait_until("muted call without test devices", |cx| {
        Arc::strong_count(&meter) == 1 && cx.update(|_, cx| voice.read(cx).session.is_some())
    });
    h.click("test-mic");
    h.cx.update(|_, cx| {
        voice.update(cx, |v, cx| {
            assert!(!v.testing_mic() && !v.transmitting());
            drop(v.leave(cx));
        })
    });
}

#[cfg(debug_assertions)]
#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn component_library_keeps_examples_local_before_and_after_sign_in() {
    let mut h = open_app();
    h.use_windows_frame();
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(800.)));
    h.tab_to(|label| label == "Developer · Component library");
    h.press_enter();
    assert!(h.cx.debug_bounds("library-composer").is_some());
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("component-library").is_some());
    // Escape returns focus to the launcher, so Enter can open it again.
    h.press_enter();
    assert!(h.cx.debug_bounds("library-composer").is_some());
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(h.cx.debug_bounds("caption-brand").is_none());
    h.click("library-composer");
    h.cx.simulate_input("Local only");
    h.click("send-message");
    assert!(h.cx.debug_bounds("library-sent").is_some());
    assert!(h.cx.debug_bounds("send-message").is_none());
    h.click("library-Navigation");
    h.click("library-Voice");
    h.click("sample-mic");
    h.cx.simulate_accessibility_activation();
    h.accessible("Button", "Unmute");
    h.click("library-Controls");
    assert!(h.shows_hand("delay-slider"));
    h.click("delay-number");
    h.cx.dispatch_action(gpui_component::input::SelectAll);
    h.cx.simulate_input("42");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("delay-number").is_some());
    h.cx.dispatch_action(gpui_component::input::SelectAll);
    h.cx.dispatch_action(gpui_component::input::Copy);
    assert_eq!(h.cx.read_from_clipboard().unwrap().text().unwrap(), "20");
    h.click("sample-delete");
    h.accessible("AlertDialog", "Delete example?");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.click("status-away");
    h.click("status-online");
    assert!(h.cx.debug_bounds("direct-unavailable").is_some());
    assert!(h.shows_hand("preview-errors"));
    h.click("preview-errors");
    assert!(h.cx.debug_bounds("direct-unavailable").is_none());
    h.click("preview-errors");
    h.click("retry-history");
    assert!(h.cx.debug_bounds("retry-history").is_none());
    h.click("sample-device");
    h.cx.simulate_keystrokes("down down enter");
    h.accessible("Button", "Speakers: Headphones");
    h.click("sample-device");
    assert!(h.shows_hand("dropdown-option-Headphones"));
    assert!(h.shows_hand("dropdown-option-System default"));
    h.click("dropdown-option-System default");
    h.accessible("Button", "Speakers: System default");
    h.click("preview-notifications");
    h.cx.simulate_keystrokes("down enter");
    h.cx.run_until_parked();
    assert!(h.cx.update(|window, cx| !window.notifications(cx).is_empty()));
    h.click("library-Server settings");
    assert!(h.shows_hand("sample-role-2"));
    assert!(!h.shows_hand("sample-role-3"));
    // The clear space above the rounded fill still belongs to the row.
    let guest = h.cx.debug_bounds("sample-role-2").unwrap();
    let owner = h.cx.debug_bounds("sample-role-3").unwrap();
    h.cx.simulate_click(
        gpui::point(guest.center().x, guest.top() + gpui::px(1.)),
        Default::default(),
    );
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("sample-role-3").unwrap().top() > owner.top());
    h.click("sample-role-2");
    h.click("sample-open");
    h.tab_to(|label| label == "Save example");
    h.press_enter();
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("caption-brand").is_some());

    h.sign_in(&unique("library"));
    let chat = h.chat_view();
    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone().unwrap());
    let name = h.cx.update(|_, cx| settings.read(cx).inputs.name.clone());
    h.cx.update(|w, cx| name.update(cx, |input, cx| input.set_value("Draft", w, cx)));
    h.click("page-Component library");
    assert!(h.cx.debug_bounds("settings-sidebar").is_some());
    h.click("library-Voice");
    h.click("sample-mic");
    h.click("library-Messages");
    assert!(h.cx.debug_bounds("library-composer").is_some());
    assert!(h.cx.debug_bounds("library-sent").is_none());
    h.click("library-composer");
    h.cx.simulate_input("@B");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("suggestions").is_some());
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("suggestions").is_none());
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("library-sent").is_some());
    h.click("page-My account");
    assert!(h.cx.debug_bounds("library-composer").is_none());
    assert_eq!(h.cx.update(|_, cx| name.read(cx).value()), "Draft");
    h.click("cancel-profile");
    h.click("back-to-chat");
    h.cx.update(|_, cx| {
        let chat = chat.read(cx);
        assert!(chat.composer.read(cx).wire(cx).is_empty());
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn profile_save_bar_keeps_the_focused_field_in_view() {
    use gpui::{px, size};

    let host = OwnServer::start();
    let dir = Arc::new(TempDir(
        std::env::temp_dir().join(unique("zoomed-profile-")),
    ));
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(dir.0.join("zoom-percent"), "150").unwrap();
    let mut h = open_app_in(dir, Arc::new(TestVault::default()));
    h.use_windows_frame();
    h.enter(&host.url(), "owner", false);
    let chat = h.chat_view();
    h.cx.simulate_resize(size(px(640.), px(480.)));
    h.click("open-settings");
    let name = h.cx.update(|_, cx| {
        chat.read(cx)
            .settings
            .as_ref()
            .unwrap()
            .read(cx)
            .inputs
            .name
            .clone()
    });
    let at = h.cx.update(|_, cx| name.read(cx).input_bounds().center());
    h.cx.simulate_click(at, Default::default());
    h.cx.simulate_input("x");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("cancel-profile").is_some());
    let check_name = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| w.simulate_next_frame(cx));
        cx.run_until_parked();
        let viewport = cx.debug_bounds("settings-viewport").unwrap();
        let field = cx.update(|_, cx| name.read(cx).input_bounds());
        assert!(
            field.top() >= viewport.top() && field.bottom() <= viewport.bottom(),
            "{field:?} in {viewport:?}"
        );
    };
    check_name(h.cx);

    // Restoring a maximised window stacks the preview above the same draft.
    h.cx.simulate_resize(size(px(1650.), px(1200.)));
    h.cx.run_until_parked();
    check_name(h.cx);
    h.cx.simulate_resize(size(px(640.), px(480.)));
    h.cx.run_until_parked();
    check_name(h.cx);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn profile_camera_opens_the_picker_and_removal_requires_confirmation() {
    use gpui::{MouseButton, ScrollDelta, ScrollEvent, point};

    let mut h = open_app();
    h.cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    h.sign_in(&unique("profile"));
    let chat = h.chat_view();
    h.click("open-settings");
    h.click("status-away");
    h.wait_until("away status", |cx| {
        cx.update(|_, cx| chat.read(cx).state.my_member().unwrap().status == PresenceStatus::Away)
    });
    assert!(h.cx.debug_bounds("cancel-profile").is_none());
    let profile = h.cx.debug_bounds("upload-avatar").unwrap();
    h.click("upload-avatar");
    assert!(h.cx.did_prompt_for_paths());
    h.cx.simulate_path_prompt_response(|_| None);
    h.cx.run_until_parked();
    assert_eq!(h.cx.debug_bounds("upload-avatar").unwrap(), profile);
    assert!(h.cx.debug_bounds("remove-avatar").is_none());

    let path = h._dir.0.join("landscape.png");
    std::fs::write(&path, b"not an image").unwrap();
    h.click("upload-avatar");
    h.cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    h.wait_until("unreadable image", |cx| {
        cx.debug_bounds("avatar-error").is_some()
    });
    h.click("avatar-cancel");

    image::RgbaImage::from_fn(128, 64, |x, y| {
        image::Rgba([x as u8, y as u8, 170, if x < 50 { 0 } else { 255 }])
    })
    .save(&path)
    .unwrap();
    h.click("upload-avatar");
    h.cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![path.clone()])
    });
    h.wait_until("avatar preview", |cx| {
        cx.debug_bounds("avatar-crop").is_some()
    });
    h.click("avatar-cancel");
    assert!(h.cx.debug_bounds("remove-avatar").is_none());
    h.click("upload-avatar");
    h.cx.simulate_path_prompt_response(|_| Some(vec![path]));
    h.wait_until("avatar preview", |cx| {
        cx.debug_bounds("avatar-crop").is_some()
    });
    h.click("avatar-zoom");
    assert!(h.cx.debug_bounds("avatar-zoom-100").is_none());
    h.click("avatar-reset");
    assert!(h.cx.debug_bounds("avatar-zoom-100").is_some());
    let bounds = h.cx.debug_bounds("avatar-crop").unwrap();
    let start = bounds.center();
    h.cx.simulate_mouse_move(start, None, Default::default());
    h.cx.simulate_event(ScrollEvent {
        position: start,
        delta: ScrollDelta::Lines(point(0., 20.)),
        ..Default::default()
    });
    assert!(h.cx.debug_bounds("avatar-zoom-200").is_some());
    // At 200% the visible square is 32px wide. Drag its origin from (48,16) to (38,8).
    let end = start + point(bounds.size.width * (10. / 32.), bounds.size.height / 4.);
    h.cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    for at in [start + point(gpui::px(10.), gpui::px(4.)), end] {
        h.cx.simulate_mouse_move(at, Some(MouseButton::Left), Default::default());
        h.cx.run_until_parked();
    }
    h.cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    h.click("avatar-apply");
    h.wait_until("avatar uploaded", |cx| {
        cx.debug_bounds("remove-avatar").is_some() && cx.debug_bounds("avatar-crop").is_none()
    });
    let avatar = h.cx.update(|_, cx| {
        chat.read(cx)
            .state
            .my_member()
            .unwrap()
            .avatar
            .clone()
            .unwrap()
    });
    let bytes = tokio().block_on(async {
        reqwest::get(Auth::new(&url()).file_url(&avatar))
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
    });
    let output = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .unwrap()
        .into_rgba8();
    assert_eq!(output.dimensions(), (512, 512));
    assert_eq!(output.get_pixel(100, 256)[3], 0);
    assert_eq!(output.get_pixel(392, 104).0, [62, 14, 170, 255]);
    h.click("edit-avatar");
    h.wait_until("original framing", |cx| {
        cx.debug_bounds("avatar-zoom-200").is_some()
    });
    h.click("avatar-reset");
    h.cx.simulate_keystrokes("escape");
    assert!(
        !h.cx.update(|w, cx| w.has_active_dialog(cx)),
        "editor stayed open"
    );
    assert_eq!(
        h.cx.update(|_, cx| chat.read(cx).state.my_member().unwrap().avatar.clone()),
        Some(avatar)
    );
    h.click("upload-avatar");
    assert!(h.cx.did_prompt_for_paths());
    h.cx.simulate_path_prompt_response(|_| None);
    assert!(
        !h.cx.update(|w, cx| w.has_active_dialog(cx)),
        "camera also opened editor"
    );
    h.click("remove-avatar");
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(
        !h.cx.update(|w, cx| w.has_active_dialog(cx)),
        "remove also opened editor"
    );
    assert!(h.cx.debug_bounds("remove-avatar").is_some());
    h.click("remove-avatar");
    h.cx.simulate_keystrokes("tab enter");
    h.wait_until("avatar removed", |cx| {
        cx.debug_bounds("remove-avatar").is_none()
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn zoom_scales_settings_and_chat_and_survives_relaunch() {
    use gpui::{px, size};
    use ripcord_client::protocol::methods::{SetAvatar, SetImageParams};
    let mut h = open_app();
    h.sign_in(&unique("zoom"));
    let chat = h.chat_view();
    let (client, channel_id) = h.cx.update(|_, cx| {
        let chat = chat.read(cx);
        (chat.client.clone(), chat.selected.unwrap())
    });
    let rt = tokio();
    let png = include_bytes!("../../../spikes/desktop-chat/assets/emoji/cat.png");
    let file = rt
        .block_on(Auth::new(&url()).upload(&client.tokens().token, "cat.png", png.to_vec()))
        .unwrap();
    rt.block_on(client.request::<SetAvatar>(SetImageParams {
        file_id: Some(file.id),
    }))
    .unwrap();
    let message = rt
        .block_on(client.request::<SendMessage>(SendMessageParams {
            channel_id,
            content: "Check my avatar".into(),
            files: vec![],
        }))
        .unwrap();
    let photo: &'static str = format!("message-avatar-{}", message.id).leak();
    let initial: &'static str = format!("message-initial-{}", message.id).leak();
    h.wait_until("the uploaded avatar in chat", |cx| {
        cx.debug_bounds(photo).is_some()
    });
    h.cx.simulate_resize(size(px(1000.), px(700.)));
    h.cx.run_until_parked();
    assert_eq!(h.cx.debug_bounds("chat-pane").unwrap().origin.x, px(248.));
    let dpi = h.cx.update(|window, _| window.scale_factor());
    h.click("open-settings");
    h.click("page-Appearance");
    let original_height = h.cx.debug_bounds("page-Appearance").unwrap().size.height;
    assert_eq!(
        h.cx.debug_bounds("preview-avatar").unwrap().size.width,
        px(40.)
    );
    assert!(h.cx.debug_bounds("apply-preview").is_none());
    h.click("zoom-150");
    h.cx.simulate_resize(size(px(640.), px(480.)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("apply-preview").unwrap().bottom() <= px(480.));
    h.click("cancel-preview");
    assert!(h.cx.debug_bounds("apply-preview").is_none());
    assert_eq!(
        h.cx.debug_bounds("preview-avatar").unwrap().size.width,
        px(40.)
    );
    h.cx.simulate_resize(size(px(1000.), px(700.)));
    h.cx.run_until_parked();
    assert!(!h.shows_hand("restore-defaults"));
    assert!(h.shows_hand("show-avatars"));
    h.click("show-avatars");
    assert!(h.shows_hand("restore-defaults"));
    h.click("zoom-125");
    assert_eq!(
        h.cx.debug_bounds("preview-initial").unwrap().size.width,
        px(50.)
    );
    assert_eq!(
        h.cx.debug_bounds("page-Appearance").unwrap().size.height,
        original_height
    );
    assert!(h.cx.debug_bounds("draft-Appearance").is_some());
    h.tab_to(|label| label == "Apply preview");
    h.press_enter();
    assert!(h.cx.debug_bounds("draft-Appearance").is_none());
    assert_eq!(
        h.cx.debug_bounds("preview-initial").unwrap().size.width,
        px(50.)
    );
    let code_size = h.cx.update(|_, cx| {
        gpui_component::Theme::global(cx)
            .typography_tokens()
            .mono_md
            .size
    });
    assert_eq!(code_size, px(16.25));
    let height = h.cx.debug_bounds("page-Appearance").unwrap().size.height;
    assert!((height - original_height * 1.25).abs() < px(1.));
    // Removing the focused draft action must not disable Settings shortcuts.
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds(initial).is_some());
    assert!(h.cx.debug_bounds(photo).is_none());
    assert_eq!(h.cx.debug_bounds("chat-pane").unwrap().origin.x, px(310.));
    assert_eq!(
        h.cx.debug_bounds("account-panel").unwrap().bottom(),
        px(685.)
    );
    assert!(h.cx.debug_bounds("members-rail").is_none());
    assert_eq!(h.cx.update(|window, _| window.scale_factor()), dpi);

    let mut reopened = h.relaunch();
    reopened.chat_view();
    reopened.cx.simulate_resize(size(px(1000.), px(700.)));
    reopened.cx.run_until_parked();
    assert_eq!(
        reopened.cx.debug_bounds("chat-pane").unwrap().origin.x,
        px(310.)
    );
    // The compact icon rail still exposes the same pages at high zoom.
    reopened.cx.simulate_resize(size(px(580.), px(820.)));
    reopened.cx.run_until_parked();
    reopened.click("open-settings");
    reopened.click("edit-avatar");
    reopened.wait_until("published avatar after relaunch", |cx| {
        cx.debug_bounds("avatar-crop").is_some()
    });
    reopened.click("avatar-cancel");
    reopened.click("page-Appearance");
    assert!(reopened.cx.debug_bounds("preview-initial").is_some());
    reopened.click("restore-defaults");
    assert_eq!(
        reopened
            .cx
            .debug_bounds("preview-avatar")
            .unwrap()
            .size
            .width,
        px(40.)
    );
    reopened.click("apply-preview");
    reopened.click("back-to-chat");
    reopened.cx.simulate_resize(size(px(1000.), px(700.)));
    reopened.cx.run_until_parked();
    reopened.wait_until("the restored avatar in chat", |cx| {
        cx.debug_bounds(photo).is_some()
    });
    assert_eq!(
        reopened.cx.debug_bounds("chat-pane").unwrap().origin.x,
        px(248.)
    );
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
            password: PASSWORD.clone(),
        }))
        .unwrap();
    let code = |offset_steps| totp_code(&setup.secret, offset_steps);
    rt.block_on(client.request::<TotpConfirm>(TotpConfirmParams {
        setup_token: setup.setup_token.clone(),
        code: code(0),
    }))
    .unwrap();
    drop(client);

    // With an authenticator code.
    let mut h = open_app();
    let view = h.sign_in_again(&carol.to_uppercase());
    let v = view.clone();
    h.wait_until("the 2FA step", |cx| {
        cx.update(|_, cx| v.read(cx).step() == "2fa")
    });
    h.type_into(|v| &v.code, &view, &code(1));
    h.submit(&view);
    let chat = h.chat_view();
    h.cx.update(|_, cx| chat.update(cx, |chat, cx| chat.sign_out(cx)));

    // A wrong code is refused; then a recovery code works.
    let view = h.sign_in_again(&carol);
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
fn an_owner_sets_the_server_password_and_registration_from_access() {
    let host = OwnServer::start();
    let mut h = open_app();
    h.enter(&host.url(), "owner", false);
    let chat = h.chat_view();
    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    h.cx.update(|w, cx| settings.update(cx, |s, cx| s.open(Page::Server, w, cx)));
    h.cx.run_until_parked();
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };
    let server = |h: &mut Harness| h.cx.update(|_, cx| chat.read(cx).state.server.clone());

    let open =
        h.cx.update(|_, cx| chat.read(cx).state.server.allow_new_users);

    // Overview links to live access controls, separate from saving details.
    assert!(h.cx.debug_bounds("save-server").is_none());
    assert!(h.cx.debug_bounds("change-server-password").is_none());
    click(h.cx, "manage-access");
    assert!(h.cx.debug_bounds("save-server").is_none());
    assert!(h.cx.debug_bounds("change-server-password").is_some());
    assert!(!server(&mut h).has_password);

    // Setting a password makes every sign-in ask for it, existing members
    // included.
    click(h.cx, "change-server-password");
    let input =
        h.cx.update(|_, cx| settings.read(cx).inputs.server_password.clone());
    h.cx.update(|w, cx| input.update(cx, |i, cx| i.set_value("shared-secret", w, cx)));
    // Cancelling a Details draft keeps the pending password and the live change.
    click(
        h.cx,
        if open {
            "invite-only"
        } else {
            "allow-new-users"
        },
    );
    h.wait_until("registration changed", |cx| {
        cx.update(|_, cx| chat.read(cx).state.server.allow_new_users != open)
    });
    click(h.cx, "page-Overview");
    let server_name =
        h.cx.update(|_, cx| settings.read(cx).inputs.server_name.clone());
    h.cx.update(|w, cx| server_name.update(cx, |i, cx| i.set_value("Draft name", w, cx)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("draft-Access").is_some());
    assert!(h.cx.debug_bounds("draft-Overview").is_some());
    assert!(h.cx.debug_bounds("save-server").is_some());
    click(h.cx, "cancel-server");
    assert_eq!(
        h.cx.update(|_, cx| server_name.read(cx).value().to_string()),
        server(&mut h).name
    );
    assert_eq!(h.cx.update(|_, cx| input.read(cx).value()), "shared-secret");
    assert_ne!(server(&mut h).allow_new_users, open);
    assert!(h.cx.debug_bounds("draft-Overview").is_none());
    click(h.cx, "page-Access");
    click(h.cx, "set-server-password");
    assert!(h.cx.debug_bounds("draft-Access").is_none());
    h.wait_until("the server password", |cx| {
        cx.update(|_, cx| chat.read(cx).state.server.has_password)
            && cx.debug_bounds("set-server-password").is_none()
    });
    let rt = tokio();
    let login = |server_password: Option<&str>| {
        rt.block_on(Auth::new(&host.url()).login(&LoginRequest {
            identity: "owner".into(),
            password: PASSWORD.clone(),
            server_password: server_password.map(Into::into),
            ..Default::default()
        }))
    };
    assert!(login(None).is_err());
    assert!(matches!(
        login(Some("shared-secret")),
        Ok(LoginResponse::Ok(_))
    ));

    // Remove asks first; cancelling keeps it.
    click(h.cx, "remove-server-password");
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(server(&mut h).has_password);
    click(h.cx, "remove-server-password");
    h.cx.simulate_keystrokes("tab enter");
    h.wait_until("the server password to go", |cx| {
        cx.update(|_, cx| !chat.read(cx).state.server.has_password)
    });
    assert!(matches!(login(None), Ok(LoginResponse::Ok(_))));

    click(
        h.cx,
        if open {
            "allow-new-users"
        } else {
            "invite-only"
        },
    );
    h.wait_until("the original registration setting", |cx| {
        cx.update(|_, cx| chat.read(cx).state.server.allow_new_users == open)
    });
    assert!(h.cx.debug_bounds("draft-Access").is_none());
    click(h.cx, "open-invites");
    assert_eq!(h.cx.update(|_, cx| settings.read(cx).page), Page::Invites);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn storage_counts_stored_files_and_confirms_automatic_deletion() {
    use ripcord_client::protocol::{Empty, StorageOverflowAction, methods::GetStorageSettings};

    let host = OwnServer::start();
    let mut h = open_app();
    h.cx.simulate_accessibility_activation();
    h.cx.simulate_resize(gpui::size(gpui::px(1080.), gpui::px(860.)));
    h.enter(&host.url(), "owner", false);
    let chat = h.chat_view();
    let client = h.cx.update(|_, cx| chat.read(cx).client.clone());
    let rt = tokio();
    let read = || {
        rt.block_on(client.request::<GetStorageSettings>(Empty {}))
            .unwrap()
    };
    let file = rt
        .block_on(client.upload("test.bin", vec![1; 768]))
        .unwrap();
    assert_eq!(read().used_bytes, Some(0));
    rt.block_on(client.request::<SendMessage>(SendMessageParams {
        channel_id: 1,
        content: "attachment".into(),
        files: vec![file.id],
    }))
    .unwrap();

    h.cx.update(|w, cx| chat.update(cx, |chat, cx| chat.open_settings(w, cx)));
    h.click("page-Storage");
    h.wait_until("storage limits", |cx| {
        cx.debug_bounds("server-quota").is_some()
    });
    h.accessible("Label", "768 B used");
    let edit = |h: &mut Harness, id, text: &str| {
        h.click(id);
        h.cx.dispatch_action(gpui_component::input::SelectAll);
        h.cx.simulate_input(text);
        h.cx.run_until_parked();
    };
    edit(&mut h, "file-limit", "900 B");
    edit(&mut h, "user-quota", "4 KiB");
    edit(&mut h, "server-quota", "0");
    h.click("delete-oldest");
    h.click("page-Overview");
    h.click("page-Storage");
    h.click("save-storage");
    assert!(h.cx.update(|w, cx| w.has_active_dialog(cx)));
    h.press_enter();
    assert_eq!(read().overflow_action, StorageOverflowAction::Prevent);
    h.click("save-storage");
    h.click("confirm-admin");
    h.wait_until("unlimited quota", |cx| {
        cx.debug_bounds("draft-Storage").is_none()
    });
    h.accessible("Label", "Unlimited quota");
    let saved = read();
    assert_eq!(saved.overflow_action, StorageOverflowAction::DeleteOldFiles);
    assert_eq!(
        (saved.max_file_size, saved.quota, saved.quota_per_user),
        (900, 0, 4096)
    );

    // A finite quota activates the saved policy even without touching the selector.
    edit(&mut h, "server-quota", "512 B");
    h.click("save-storage");
    assert!(h.cx.update(|w, cx| w.has_active_dialog(cx)));
    let dialog = h.cx.update(|w, _| w.debug_a11y_tree_json().unwrap());
    assert!(dialog.contains("256 B over the proposed 512 B quota"));
    h.cx.simulate_keystrokes("escape");
    assert_eq!(read().quota, 0);
    edit(&mut h, "server-quota", "1 KiB");
    h.click("save-storage");
    h.click("confirm-admin");
    h.wait_until("finite quota", |cx| {
        cx.debug_bounds("draft-Storage").is_none()
    });
    h.accessible("Label", "256 B remaining");
    h.click("prevent");
    h.click("allow-uploads");
    h.click("save-storage");
    h.wait_until("uploads disabled", |cx| {
        cx.debug_bounds("draft-Storage").is_none()
    });
    assert!(!read().uploads_enabled);
    assert!(rt.block_on(client.upload("disabled.bin", vec![1])).is_err());
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn storage_follows_either_permission_and_closes_on_revocation() {
    use ripcord_client::protocol::{
        Empty,
        methods::{GetStorageSettings, UpdateStorageParams, UpdateStorageSettings},
    };
    let host = OwnServer::start();
    let auth = Auth::new(&host.url());
    let rt = tokio();
    let mut tokens = register(&auth, &rt, "owner");
    let owner = rt.block_on(Client::connect(auth, &mut tokens)).unwrap();
    let state = owner.state();
    let role = state.roles.values().find(|r| r.is_default).unwrap();
    let grant = |permissions| {
        rt.block_on(owner.request::<UpdateRole>(UpdateRoleParams {
            role_id: role.id,
            name: role.name.clone(),
            color: role.color.clone(),
            permissions,
        }))
        .unwrap();
    };
    let mut h = open_app();
    h.enter(&host.url(), "operator", true);
    let chat = h.chat_view();
    let member = h.cx.update(|_, cx| chat.read(cx).client.clone());
    h.cx.update(|w, cx| chat.update(cx, |chat, cx| chat.open_settings(w, cx)));
    h.cx.run_until_parked();
    for permission in [Permission::ManageStorage, Permission::ManageSettings] {
        assert!(h.cx.debug_bounds("page-Storage").is_none());
        assert!(
            matches!(rt.block_on(member.request::<GetStorageSettings>(Empty {})),
            Err(ripcord_client::Error::Api(body)) if body.code == ErrorCode::Forbidden)
        );
        grant(vec![permission]);
        h.wait_until("storage access", |cx| {
            cx.debug_bounds("page-Storage").is_some()
        });
        h.click("page-Storage");
        h.wait_until("storage settings", |cx| {
            cx.debug_bounds("allow-uploads").is_some()
        });
        let before = rt
            .block_on(member.request::<GetStorageSettings>(Empty {}))
            .unwrap();
        h.click("allow-uploads");
        h.click("save-storage");
        h.wait_until("saved storage", |cx| {
            cx.debug_bounds("draft-Storage").is_none()
        });
        let after = rt
            .block_on(owner.request::<GetStorageSettings>(Empty {}))
            .unwrap();
        assert_ne!(before.uploads_enabled, after.uploads_enabled);
        grant(role.permissions.clone());
        h.wait_until("storage access revoked", |cx| {
            cx.debug_bounds("page-Storage").is_none() && cx.debug_bounds("allow-uploads").is_none()
        });
        assert!(
            matches!(rt.block_on(member.request::<UpdateStorageSettings>(UpdateStorageParams::default())),
            Err(ripcord_client::Error::Api(body)) if body.code == ErrorCode::Forbidden)
        );
    }
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn channel_headings_follow_access_but_settings_keeps_empty_categories() {
    use ripcord_client::protocol::{
        ChannelPermission::{Join, ViewChannel},
        methods::{
            ChannelOverrideSubject, CreateCategory, CreateCategoryParams, SetChannelOverride,
            SetChannelOverrideParams, UpdateChannel, UpdateChannelParams,
        },
    };
    let host = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&host.url());
    let mut tokens = register(&auth, &rt, "owner");
    let owner = rt.block_on(Client::connect(auth, &mut tokens)).unwrap();
    let state = owner.state();
    let role = state.roles.values().find(|r| r.is_default).unwrap();
    let grant = |permissions| {
        rt.block_on(owner.request::<UpdateRole>(UpdateRoleParams {
            role_id: role.id,
            name: role.name.clone(),
            color: role.color.clone(),
            permissions,
        }))
        .unwrap();
    };
    let access = |channel_id, permissions| {
        rt.block_on(
            owner.request::<SetChannelOverride>(SetChannelOverrideParams {
                subject: ChannelOverrideSubject {
                    channel_id,
                    role_id: Some(role.id),
                    user_id: None,
                },
                permissions,
            }),
        )
        .unwrap();
    };
    rt.block_on(owner.request::<CreateCategory>(CreateCategoryParams {
        name: "Unused".into(),
    }))
    .unwrap();
    for &channel_id in state.channels.keys() {
        rt.block_on(owner.request::<UpdateChannel>(UpdateChannelParams {
            channel_id,
            private: Some(true),
            ..Default::default()
        }))
        .unwrap();
    }
    // One read-only text channel, one hidden, and two visible voices without Join.
    for id in [1, 3, 4] {
        access(id, vec![ViewChannel]);
    }
    let (proxy, online) = rt.block_on(signalling_proxy(host.port));
    let mut h = open_app();
    h.cx.simulate_accessibility_activation();
    h.sign_in_at(&proxy, "reader");
    let chat = h.chat_view();
    h.accessible("Heading", "Text Channels");
    assert!(h.cx.debug_bounds("channel-1").is_some());
    for hidden in [
        "channel-2",
        "channel-3",
        "channel-4",
        "category-2",
        "category-3",
    ] {
        assert!(h.cx.debug_bounds(hidden).is_none(), "{hidden}");
    }
    access(1, vec![]);
    h.wait_until("last readable channel hidden", |cx| {
        cx.debug_bounds("category-1").is_none()
    });
    h.accessible("Label", "No channels available");
    access(3, vec![ViewChannel, Join]);
    h.wait_until("listen-only channel", |cx| {
        cx.debug_bounds("channel-3").is_some()
    });
    h.accessible("Heading", "Voice Channels");
    assert!(h.cx.debug_bounds("channel-4").is_none());
    grant(vec![Permission::ManageCategories]);
    h.wait_until("global join revoked", |cx| {
        cx.debug_bounds("category-2").is_none()
    });

    online.send_replace(false);
    h.wait_until("offline", |cx| {
        cx.update(|_, cx| chat.read(cx).client.status() == Status::Reconnecting)
    });
    grant(vec![
        Permission::ManageCategories,
        Permission::JoinVoiceChannels,
    ]);
    online.send_replace(true);
    h.wait_until("join restored on reconnect", |cx| {
        cx.debug_bounds("channel-3").is_some()
    });
    assert!(h.cx.debug_bounds("channel-4").is_none());
    h.click("open-settings");
    h.click("page-Channels");
    assert_eq!(h.accessible("Button", "Category actions"), 3);
    assert!(h.cx.debug_bounds("admin-channel-4").is_some());
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn category_prompt_respects_keyboard_focus() {
    let host = OwnServer::start();
    let mut h = open_app();
    h.cx.simulate_accessibility_activation();
    h.enter(&host.url(), "owner", false);
    let chat = h.chat_view();
    h.click("open-settings");
    h.click("page-Channels");
    for name in ["Cancelled", "Created"] {
        h.tab_to(|label| label == "New category");
        h.press_enter();
        h.accessible("AlertDialog", "New category");
        h.cx.simulate_input(name);
        h.cx.run_until_parked();
        if name == "Cancelled" {
            h.tab_to(|label| label == "Cancel");
        }
        h.press_enter();
        assert!(!h.cx.update(|w, cx| w.has_active_dialog(cx)));
    }
    h.wait_until("category submitted from the input", |cx| {
        cx.update(|_, cx| {
            chat.read(cx)
                .state
                .categories
                .values()
                .any(|c| c.name == "Created")
        })
    });
    assert!(!h.cx.update(|_, cx| {
        chat.read(cx)
            .state
            .categories
            .values()
            .any(|c| c.name == "Cancelled")
    }));
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn an_owner_opens_every_admin_page() {
    let host = OwnServer::start();
    let mut h = open_app();
    h.enter(&host.url(), "owner", false);
    let chat = h.chat_view();

    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    let pages = h.cx.update(|_, cx| settings.read(cx).pages());
    assert_eq!(
        pages,
        [
            Page::Account,
            Page::Appearance,
            Page::Voice,
            Page::Server,
            Page::Access,
            Page::Invites,
            Page::Channels,
            Page::Roles,
            Page::Emoji,
            Page::Storage,
            #[cfg(debug_assertions)]
            Page::Library,
        ]
    );
    // In a short window the wheel must reach the sidebar over unselected rows.
    h.cx.simulate_resize(gpui::size(gpui::px(960.), gpui::px(320.)));
    h.cx.run_until_parked();
    let row = h.cx.debug_bounds("page-Appearance").unwrap();
    h.cx.simulate_mouse_move(row.center(), None, Default::default());
    h.cx.simulate_event(gpui::ScrollEvent {
        position: row.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-48.))),
        ..Default::default()
    });
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("page-Appearance").unwrap().top() < row.top());
    h.cx.simulate_resize(gpui::size(gpui::px(580.), gpui::px(660.)));
    let name = h.cx.update(|_, cx| settings.read(cx).inputs.name.clone());
    let saved_name =
        h.cx.update(|_, cx| chat.read(cx).state.my_member().unwrap().name.clone());
    h.cx.update(|window, cx| {
        name.update(cx, |input, cx| input.set_value("Draft", window, cx));
    });
    h.cx.run_until_parked();
    for (selector, page) in [
        ("page-Voice & video", Page::Voice),
        ("page-Overview", Page::Server),
        ("page-Access", Page::Access),
        ("page-Storage", Page::Storage),
        ("page-Channels", Page::Channels),
        ("page-Roles", Page::Roles),
        ("page-Invites", Page::Invites),
        ("page-Emoji", Page::Emoji),
        ("page-My account", Page::Account),
    ] {
        let target = h.cx.debug_bounds(selector).unwrap().center();
        h.cx.simulate_click(target, Default::default());
        h.cx.run_until_parked();
        assert_eq!(h.cx.update(|_, cx| settings.read(cx).page), page);
    }
    assert_eq!(h.cx.update(|_, cx| name.read(cx).value()), "Draft");
    let cancel = h.cx.debug_bounds("cancel-profile").unwrap().center();
    h.cx.simulate_click(cancel, Default::default());
    h.cx.run_until_parked();
    assert_eq!(
        h.cx.update(|_, cx| name.read(cx).value().to_string()),
        saved_name
    );

    // Moving between the two seeded text channels preserves each draft.
    let click = |cx: &mut VisualTestContext, selector| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };
    let scroll = |cx: &mut VisualTestContext, selector, lines| {
        let position = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_mouse_move(position, None, Default::default());
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Lines(gpui::point(0., lines)),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    click(h.cx, "page-Channels");
    click(h.cx, "admin-channel-1");
    let topic =
        h.cx.update(|_, cx| settings.read(cx).inputs.channel_topic.clone());
    let original = h.cx.update(|_, cx| topic.read(cx).value());
    h.cx.update(|w, cx| topic.update(cx, |i, cx| i.set_value("Plans", w, cx)));
    h.cx.run_until_parked();
    // The compact editor and save bar leave only part of the next row visible.
    scroll(h.cx, "admin-channel-1", -3.);
    click(h.cx, "admin-channel-2");
    assert!(h.cx.debug_bounds("draft-channel-1").is_some());
    assert_eq!(h.cx.update(|_, cx| settings.read(cx).channel), Some(2));
    assert_ne!(h.cx.update(|_, cx| topic.read(cx).value()), "Plans");
    // Back also protects drafts in collapsed rows on other pages. The
    // sidebar marks the page with the draft, and the warning leads to it.
    click(h.cx, "page-Roles");
    assert!(h.cx.debug_bounds("draft-Channels").is_some());
    assert!(h.cx.debug_bounds("draft-Roles").is_none());
    click(h.cx, "back-to-chat");
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    click(h.cx, "back-to-chat");
    h.tab_to(|label| label == "Review Channels");
    h.press_enter();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(h.cx.update(|_, cx| settings.read(cx).page), Page::Channels);
    click(h.cx, "page-Channels");
    // The compact editor brought the second channel to the top of the list.
    scroll(h.cx, "admin-channel-2", 10.);
    click(h.cx, "admin-channel-1");
    assert!(h.cx.debug_bounds("draft-channel-1").is_none());
    assert_eq!(h.cx.update(|_, cx| topic.read(cx).value()), "Plans");
    click(h.cx, "cancel-edit");
    assert_eq!(h.cx.update(|_, cx| topic.read(cx).value()), original);
    click(h.cx, "admin-channel-1");
    assert!(h.cx.debug_bounds("save-edit").is_none());

    // A new role opens in place, even if the reply beats the list update.
    click(h.cx, "page-Roles");
    click(h.cx, "create-role");
    h.wait_until("new role editor", |cx| {
        cx.debug_bounds("group-Messages").is_some()
    });
    let id = h.cx.update(|_, cx| settings.read(cx).role.unwrap());
    click(h.cx, "group-Voice & video");
    assert!(h.cx.debug_bounds("perm-SHARE_SCREEN").is_none());
    click(h.cx, "group-Messages");
    let send = h.cx.debug_bounds("perm-SEND_MESSAGES").unwrap();
    h.cx.simulate_click(
        gpui::point(send.left() + gpui::px(8.), send.center().y),
        Default::default(),
    );
    h.cx.run_until_parked();
    click(h.cx, "group-Messages");
    let role_row: &'static str = format!("admin-role-{id}").leak();
    let marker: &'static str = format!("draft-role-{id}").leak();
    click(h.cx, role_row);
    assert!(h.cx.debug_bounds(marker).is_some());
    click(h.cx, role_row);
    assert!(h.cx.debug_bounds(marker).is_none());
    click(h.cx, "save-edit");
    h.wait_until("saved role permissions", |cx| {
        cx.update(|_, cx| chat.read(cx).state.roles[&id].permissions == [Permission::SendMessages])
    });

    // Banning bob through his profile actions shows him as banned; unbanning
    // brings him back.
    let rt = tokio();
    let bob = unique("bob");
    let bob_tokens = register(&Auth::new(&host.url()), &rt, &bob);
    let bob_id = rt
        .block_on(Client::connect(
            Auth::new(&host.url()),
            &mut bob_tokens.clone(),
        ))
        .unwrap()
        .state()
        .me
        .id;
    let banned = |h: &mut Harness, want: bool, what: &str| {
        let c = chat.clone();
        h.wait_until(what, |cx| {
            cx.update(|_, cx| {
                c.read(cx)
                    .state
                    .members
                    .get(&bob_id)
                    .is_some_and(|m| m.banned == want)
            })
        });
    };
    for (action, want, what) in [
        (Action::Ban, true, "bob banned"),
        (Action::Unban, false, "bob unbanned"),
    ] {
        h.cx.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                chat.moderate(bob_id, action, None, Default::default(), window, cx)
            })
        });
        banned(&mut h, want, what);
    }

    // Creating an invite lists it.
    h.cx.update(|window, cx| settings.update(cx, |s, cx| s.create_invite(window, cx)));
    let s = settings.clone();
    h.wait_until("the new invite", |cx| {
        cx.update(|_, cx| !s.read(cx).invites.is_empty())
    });

    // Back remains reachable even when the sidebar needs to scroll.
    h.cx.simulate_resize(gpui::size(gpui::px(580.), gpui::px(360.)));
    h.cx.run_until_parked();
    let back = h.cx.debug_bounds("back-to-chat").unwrap().center();
    h.cx.simulate_click(back, Default::default());
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| chat.read(cx).settings.is_none()));

    // Escape from a focused field needs explicit confirmation to discard it.
    h.cx.update(|w, cx| chat.update(cx, |c, cx| c.open_settings(w, cx)));
    h.cx.run_until_parked();
    h.cx.update(|w, cx| {
        let settings = chat.read(cx).settings.clone().unwrap();
        let name = settings.read(cx).inputs.name.clone();
        name.update(cx, |i, cx| {
            i.set_value("Unsaved", w, cx);
            i.focus(w, cx);
        });
    });
    h.cx.run_until_parked();
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(h.cx.update(|_, cx| chat.read(cx).settings.is_some()));
    click(h.cx, "back-to-chat");
    h.cx.simulate_keystrokes("tab enter");
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| chat.read(cx).settings.is_none()));
    assert_eq!(
        h.cx.update(|_, cx| chat.read(cx).state.my_member().unwrap().name.clone()),
        saved_name
    );
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn an_owner_copies_and_revokes_an_invite() {
    let host = OwnServer::fresh();
    let mut h = open_app();
    h.use_windows_frame();
    h.cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    let view = h.credentials(&host.url(), "owner", true);
    h.type_into(
        |v| &v.invite,
        &view,
        &ripcord_e2e::setup::code(&host.data.0).unwrap(),
    );
    h.submit(&view);
    let chat = h.chat_view();
    assert!(h.cx.update(|_, cx| chat.read(cx).state.is_owner()));
    let client: Arc<Client> = h.cx.update(|_, cx| chat.read(cx).client.clone());
    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    h.cx.update(|w, cx| settings.update(cx, |s, cx| s.open(Page::Invites, w, cx)));
    h.cx.run_until_parked();
    let caption = h.cx.debug_bounds("window-caption").unwrap();
    let create = h.cx.debug_bounds("new-invite").unwrap();
    assert!(
        !caption.intersects(&create),
        "{caption:?} covers {create:?}"
    );
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };

    // Creating copies the new code.
    click(h.cx, "new-invite");
    let uses =
        h.cx.update(|_, cx| settings.read(cx).inputs.invite_uses.clone());
    h.cx.update(|w, cx| uses.update(cx, |i, cx| i.set_value("2", w, cx)));
    click(h.cx, "create-invite");
    // Find this owner's new invite.
    let me = h.cx.update(|_, cx| chat.read(cx).state.me.id);
    let s = settings.clone();
    let mine = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            s.read(cx)
                .invites
                .iter()
                .find(|i| i.creator_id == me && i.max_uses == Some(2))
                .cloned()
        })
    };
    h.wait_until("the new invite", |cx| mine(cx).is_some());
    let invite = mine(h.cx).unwrap();
    let clipboard = |cx: &mut VisualTestContext| cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(clipboard(h.cx).as_deref(), Some(invite.code.as_str()));

    // Copy puts an existing code back on the clipboard.
    h.cx.write_to_clipboard(gpui::ClipboardItem::new_string("other".into()));
    click(h.cx, format!("invite-copy-{}", invite.id).leak());
    assert_eq!(clipboard(h.cx).as_deref(), Some(invite.code.as_str()));

    // Revoke asks first; cancelling keeps the code, confirming removes it
    // from the list and the server.
    let revoke: &'static str = format!("invite-revoke-{}", invite.id).leak();
    click(h.cx, revoke);
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(h.cx.update(|_, cx| settings.read(cx).invites.iter().any(|i| i.id == invite.id)));
    click(h.cx, revoke);
    h.cx.simulate_keystrokes("tab enter");
    h.wait_until("the revoked invite to go", |cx| {
        cx.update(|_, cx| !s.read(cx).invites.iter().any(|i| i.id == invite.id))
    });
    let listed = tokio()
        .block_on(
            client.request::<ripcord_client::protocol::methods::ListInvites>(
                ripcord_client::protocol::Empty {},
            ),
        )
        .unwrap();
    assert!(!listed.iter().any(|i| i.id == invite.id));
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn a_saved_session_resumes_and_survives_two_factor_enrolment() {
    let mut h = open_app();
    let identity = unique("dana");
    h.sign_in(&identity);
    let chat = h.chat_view();
    // Only the user can read the non-secret session metadata.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(h._dir.0.join("session.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Turning on 2FA in settings renews the tokens, and the app saves them.
    let store = h.store();
    let before = store.restore().unwrap().unwrap().1;
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(900.)));
    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    h.click("account-security");
    h.click("toggle-two-factor");
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    let set = |h: &mut Harness,
               input: fn(
        &ripcord_desktop::settings::Inputs,
    ) -> &Entity<gpui_component::input::InputState>,
               text: String| {
        h.cx.update(|window, cx| {
            let input = input(&settings.read(cx).inputs).clone();
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        });
    };
    set(&mut h, |i| &i.totp_password, PASSWORD.clone());
    h.cx.update(|window, cx| settings.update(cx, |s, cx| s.start_totp(window, cx)));
    let s = settings.clone();
    h.wait_until("the setup QR code", |cx| {
        cx.debug_bounds("totp-qr").is_some()
    });
    h.click("copy-totp-key");
    let secret = h.cx.read_from_clipboard().unwrap().text().unwrap();
    h.cx.executor().advance_clock(Duration::from_secs(59));
    assert!(h.cx.read_from_clipboard().unwrap().text().as_ref() == Some(&secret));
    h.cx.executor().advance_clock(Duration::from_secs(1));
    h.cx.run_until_parked();
    assert!(
        h.cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
            .is_empty()
    );
    set(&mut h, |i| &i.totp_code, totp_code(&secret, 0));
    h.cx.update(|window, cx| settings.update(cx, |s, cx| s.confirm_totp(window, cx)));
    h.wait_until("2FA on", |cx| cx.update(|_, cx| s.read(cx).totp_enabled()));

    // The recovery codes get their own step once 2FA is on. They survive
    // switching pages, and leaving settings asks first, until the user says
    // they saved them. A profile draft survives switching to Security.
    let click = |cx: &mut VisualTestContext, selector| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };
    assert!(h.cx.debug_bounds("recovery-codes").is_some());
    assert!(h.cx.debug_bounds("totp-qr").is_none());
    h.click("copy-codes");
    let codes = h.cx.read_from_clipboard().unwrap().text().unwrap();
    assert_eq!(codes.lines().count(), 8);
    h.cx.executor().advance_clock(Duration::from_secs(30));
    h.click("copy-codes");
    h.cx.executor().advance_clock(Duration::from_secs(31));
    h.cx.run_until_parked();
    assert!(h.cx.read_from_clipboard().unwrap().text().as_ref() == Some(&codes));
    h.cx.write_to_clipboard(gpui::ClipboardItem::new_string("later copy".into()));
    h.cx.executor().advance_clock(Duration::from_secs(30));
    h.cx.run_until_parked();
    assert!(h.cx.read_from_clipboard().unwrap().text().as_deref() == Some("later copy"));
    h.click("download-codes");
    h.cx.simulate_new_path_selection(|_| None);
    h.cx.run_until_parked();
    let saved = h._dir.0.join("codes.txt");
    h.click("download-codes");
    h.cx.simulate_new_path_selection(|_| Some(saved.clone()));
    h.wait_until("the recovery codes file", |_| saved.exists());
    assert!(std::fs::read_to_string(saved).unwrap() == codes);
    click(h.cx, "page-Voice & video");
    click(h.cx, "page-My account");
    assert!(h.cx.debug_bounds("recovery-codes").is_some());
    click(h.cx, "back-to-chat");
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| chat.read(cx).settings.is_some()));
    click(h.cx, "codes-saved");
    assert!(h.cx.debug_bounds("recovery-codes").is_none());
    click(h.cx, "account-profile");
    let name = h.cx.update(|_, cx| settings.read(cx).inputs.name.clone());
    h.cx.update(|w, cx| name.update(cx, |i, cx| i.set_value("Draft", w, cx)));
    click(h.cx, "account-security");
    assert!(h.cx.debug_bounds("toggle-two-factor").is_some());
    h.cx.simulate_accessibility_activation();
    h.accessible("Label", ripcord_client::TRUST_NOTICE);
    h.accessible("Label", &url());
    click(h.cx, "account-profile");
    assert_eq!(
        h.cx.update(|_, cx| name.read(cx).value().to_string()),
        "Draft"
    );
    h.wait_until("the renewed tokens saved", |_| {
        store.restore().unwrap().unwrap().1 != before
    });

    // Relaunching on the same dir lands in chat without signing in.
    let mut relaunched = h.relaunch();
    let chat = relaunched.chat_view();
    let me = relaunched
        .cx
        .update(|_, cx| chat.read(cx).state.me.identity.clone());
    assert_eq!(me, identity);

    relaunched
        .cx
        .update(|w, cx| chat.update(cx, |chat, cx| chat.open_settings(w, cx)));
    relaunched.click("account-security");
    relaunched.click("sign-out-everywhere");
    assert!(relaunched.cx.update(|w, cx| w.has_active_dialog(cx)));
    relaunched.cx.simulate_keystrokes("escape");
    relaunched.cx.run_until_parked();
    let saved = relaunched.store().restore().unwrap().unwrap().1;
    relaunched.click("sign-out-everywhere");
    relaunched.cx.simulate_keystrokes("tab enter");
    relaunched.connect_view();
    assert!(relaunched.store().restore().unwrap().is_none());
    assert!(relaunched.vault.entries.lock().unwrap().is_empty());
    assert!(
        matches!(tokio().block_on(Auth::new(&url()).refresh(&saved.refresh_token)),
        Err(ripcord_client::Error::Api(body)) if body.code == ErrorCode::Unauthorized)
    );
}

/// Pass the expired access token and the HTTP refresh through to the server,
/// then hold the WebSocket upgrade that uses the new pair. Forward retries.
fn stalled_resume(
    server: &OwnServer,
    rt: &tokio::runtime::Runtime,
) -> (Harness, tokio::net::TcpStream) {
    use tokio::net::{TcpListener, TcpStream};

    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let port = server.port;
    let (tx, rx) = std::sync::mpsc::channel();
    rt.spawn(async move {
        let mut attempts = 0;
        while let Ok((mut client, _)) = listener.accept().await {
            attempts += 1;
            if attempts == 3 {
                tx.send(client).unwrap();
                continue;
            }
            tokio::spawn(async move {
                let mut server = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            });
        }
    });
    let mut tokens = register(&Auth::new(&server.url()), rt, "alex");
    tokens.token = "expired-access-token".into();
    let dir = Arc::new(TempDir(
        std::env::temp_dir().join(unique("ripcord-stalled-")),
    ));
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(
        dir.0.join("session.json"),
        serde_json::to_vec(&serde_json::json!({"serverUrl": url, "tokens": tokens})).unwrap(),
    )
    .unwrap();
    let h = open_app_in(dir, Arc::new(TestVault::default()));
    h.cx.run_until_parked();
    let socket = rx.recv_timeout(WAIT).unwrap();
    assert!(h.store().restore().unwrap().unwrap().1 == tokens);
    (h, socket)
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn credentials_survive_handshake_timeout_and_retry() {
    use tokio::io::AsyncReadExt as _;
    let server = OwnServer::start();
    let rt = tokio();
    let (mut h, mut socket) = stalled_resume(&server, &rt);
    // Let the client's real handshake timeout close the socket without a frame.
    let mut request = Vec::new();
    rt.block_on(async {
        tokio::time::timeout(WAIT * 2, socket.read_to_end(&mut request))
            .await
            .unwrap()
            .unwrap();
    });
    assert!(request.starts_with(b"GET /ws "));
    let app = h.app.clone();
    h.wait_until("retry after timeout", |cx| {
        cx.update(|_, cx| match &app.read(cx).screen {
            Screen::Resuming { failed, .. } => failed.is_some(),
            Screen::Connect(_) => panic!("handshake timeout signed the user out"),
            _ => false,
        })
    });
    let saved = h.store().restore().unwrap().unwrap().1;
    assert!(saved.token != "expired-access-token");
    h.cx.executor().advance_clock(Duration::from_millis(500));
    let chat = h.chat_view();
    assert!(h.cx.update(|_, cx| chat.read(cx).client.tokens() == saved));
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn credentials_survive_sign_in_instead_during_refresh() {
    let server = OwnServer::start();
    let rt = tokio();
    let (mut h, socket) = stalled_resume(&server, &rt);
    h.click("sign-in-instead");
    h.connect_view();
    drop(socket);
    let store = h.store();
    h.wait_until("rotation after leaving resume", |_| {
        store.restore().unwrap().unwrap().1.token != "expired-access-token"
    });
    h.connect_view();
    h.relaunch().chat_view();
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn credentials_migrate_refresh_retry_and_sign_out() {
    let server = OwnServer::start();
    let rt = tokio();
    let mut tokens = register(&Auth::new(&server.url()), &rt, "alex");
    tokens.token = "expired-access-token".into();
    let dir = Arc::new(TempDir(
        std::env::temp_dir().join(unique("ripcord-migrate-")),
    ));
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("session.json");
    let legacy =
        serde_json::to_vec(&serde_json::json!({"serverUrl": server.url(), "tokens": tokens}))
            .unwrap();
    std::fs::write(&file, &legacy).unwrap();
    let vault = Arc::new(TestVault::default());
    vault.locked.store(true, Relaxed);
    let mut h = open_app_in(dir, vault.clone());
    h.wait_until("locked storage", |cx| {
        cx.debug_bounds("retry-storage").is_some()
    });
    assert!(std::fs::read(&file).unwrap() == legacy);
    vault.locked.store(false, Relaxed);
    h.click("retry-storage");
    let chat = h.chat_view();
    let client = h.cx.update(|_, cx| chat.read(cx).client.clone());
    let store = h.store();
    assert!(client.tokens() == store.restore().unwrap().unwrap().1);
    assert!(tokens.refresh_token != client.tokens().refresh_token);
    let metadata = std::fs::read_to_string(&file).unwrap();
    assert!(!metadata.contains("tokens") && !metadata.contains(&tokens.refresh_token));

    vault.locked.store(true, Relaxed);
    let fresh = rt.block_on(client.refresh_tokens()).unwrap();
    h.wait_until("retry after rotation", |cx| {
        cx.debug_bounds("retry-storage").is_some()
    });
    vault.locked.store(false, Relaxed);
    h.click("retry-storage");
    h.wait_until("current tokens", |_| {
        store.restore().unwrap().unwrap().1 == fresh
    });
    assert_eq!(std::fs::read_to_string(file).unwrap(), metadata);

    vault.locked.store(true, Relaxed);
    let mut restarted = h.relaunch();
    restarted.wait_until("locked at launch", |cx| {
        cx.debug_bounds("retry-storage").is_some()
    });
    vault.locked.store(false, Relaxed);
    restarted.click("retry-storage");
    let chat = restarted.chat_view();
    vault.locked.store(true, Relaxed);
    restarted
        .cx
        .update(|_, cx| chat.update(cx, |chat, cx| chat.sign_out(cx)));
    restarted.wait_until("retry removal", |cx| {
        cx.debug_bounds("retry-storage").is_some()
    });
    vault.locked.store(false, Relaxed);
    restarted.click("retry-storage");
    restarted.connect_view();
    assert!(vault.entries.lock().unwrap().is_empty());
    restarted.relaunch().connect_view();
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn credentials_unavailable_temporary_sign_in_never_persists() {
    let server = OwnServer::start();
    let mut h = open_app();
    h.vault.locked.store(true, Relaxed);
    h.sign_in_at(&server.url(), "alex");
    h.wait_until("temporary sign-in", |cx| {
        cx.debug_bounds("temporary-session").is_some()
    });
    h.click("temporary-session");
    let chat = h.chat_view();
    h.vault.locked.store(false, Relaxed);
    let client = h.cx.update(|_, cx| chat.read(cx).client.clone());
    tokio().block_on(client.refresh_tokens()).unwrap();
    h.cx.run_until_parked();
    assert!(!h._dir.0.join("session.json").exists());
    assert!(h.vault.entries.lock().unwrap().is_empty());
    h.relaunch().connect_view();
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn credentials_temporary_after_failed_rotation_does_not_resume() {
    let server = OwnServer::start();
    let mut h = open_app();
    h.sign_in_at(&server.url(), "alex");
    let chat = h.chat_view();
    let client = h.cx.update(|_, cx| chat.read(cx).client.clone());
    h.vault.locked.store(true, Relaxed);
    let rt = tokio();
    rt.block_on(client.refresh_tokens()).unwrap();
    h.wait_until("temporary session after rotation", |cx| {
        cx.debug_bounds("temporary-session").is_some()
    });
    h.click("temporary-session");
    h.vault.locked.store(false, Relaxed);
    rt.block_on(client.refresh_tokens()).unwrap();
    h.cx.run_until_parked();
    h.relaunch().connect_view();
    assert!(h.vault.entries.lock().unwrap().is_empty());
}

/// A server this flow can stop and restart on the same port and data.
struct OwnServer {
    bin: String,
    data: TempDir,
    port: u16,
    child: Option<std::process::Child>,
}

impl OwnServer {
    fn start() -> OwnServer {
        Self::with_owner("owner")
    }

    fn with_owner(identity: &str) -> OwnServer {
        let server = Self::fresh();
        tokio()
            .block_on(ripcord_e2e::setup::local(
                &Auth::new(&server.url()),
                &server.data.0,
                identity,
                &PASSWORD,
            ))
            .unwrap();
        server
    }

    fn fresh() -> OwnServer {
        let bin = std::env::var("RIPCORD_E2E_SERVER_BIN").expect("RIPCORD_E2E_SERVER_BIN");
        let data = TempDir(std::env::temp_dir().join(unique("ripcord-desktop-server-")));
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut server = OwnServer {
            bin,
            data,
            port,
            child: None,
        };
        server.run();
        server
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn run(&mut self) {
        std::fs::create_dir_all(&self.data.0).unwrap();
        let child = std::process::Command::new(&self.bin)
            .env("RIPCORD_DATA_DIR", &self.data.0)
            .env("RIPCORD_HOST", "127.0.0.1")
            .env("RIPCORD_PORT", self.port.to_string())
            .env("RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE", "1000")
            .stdout(std::fs::File::create(self.data.0.join("startup")).unwrap())
            .stderr(std::fs::File::create(self.data.0.join("server.log")).unwrap())
            .spawn()
            .unwrap();
        self.child = Some(child);
        let rt = tokio();
        let auth = Auth::new(&self.url());
        let start = Instant::now();
        while rt.block_on(auth.info()).is_err() {
            assert!(start.elapsed() < WAIT, "the server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            // Unix lets the supervisor stop LiveKit. Windows has no SIGTERM,
            // so terminate the fixture's whole process tree there.
            #[cfg(unix)]
            std::process::Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()
                .unwrap();
            #[cfg(windows)]
            if child.try_wait().unwrap().is_none() {
                let status = std::process::Command::new("taskkill")
                    .args(["/pid", &child.id().to_string(), "/t", "/f"])
                    .status()
                    .unwrap();
                assert!(status.success() || child.try_wait().unwrap().is_some());
            }
            child.wait().unwrap();
        }
    }
}

impl Drop for OwnServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn an_owner_renames_an_emoji_in_its_row_and_deletes_it() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    let host = OwnServer::start();
    // Hold the first upload open without replying. Cancel must close its
    // connection, not just hide the progress indicator.
    let rt = tokio();
    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (started, upload_started) = std::sync::mpsc::channel();
    let (closed, upload_closed) = std::sync::mpsc::channel();
    let (rotated, refresh_started) = std::sync::mpsc::channel();
    let (release, resume) = tokio::sync::oneshot::channel();
    let port = host.port;
    rt.spawn(async move {
        let mut stall = Some((started, closed));
        let mut refresh = Some((rotated, resume));
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut prefix = [0; 13];
            if socket.read_exact(&mut prefix).await.is_err() {
                continue;
            }
            if &prefix == b"POST /upload "
                && let Some((started, closed)) = stall.take()
            {
                tokio::spawn(async move {
                    started.send(()).unwrap();
                    let _ = tokio::io::copy(&mut socket, &mut tokio::io::sink()).await;
                    closed.send(()).unwrap();
                });
                continue;
            }
            let hold = if &prefix == b"POST /refresh" {
                refresh.take()
            } else {
                None
            };
            tokio::spawn(async move {
                let mut server = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                server.write_all(&prefix).await.unwrap();
                if let Some((rotated, resume)) = hold {
                    // Delay the reply after the server has spent the old refresh token.
                    let (mut read, mut write) = server.split();
                    tokio::select! {
                        _ = tokio::io::copy(&mut socket, &mut write) => return,
                        first = read.read_u8() => {
                            let first = first.unwrap();
                            rotated.send(()).unwrap();
                            resume.await.unwrap();
                            if socket.write_u8(first).await.is_err() { return; }
                        }
                    }
                }
                let _ = tokio::io::copy_bidirectional(&mut socket, &mut server).await;
            });
        }
    });
    let mut h = open_app();
    h.enter(&url, "owner", false);
    let chat = h.chat_view();
    let c = chat.clone();
    h.wait_until("the owner role", |cx| {
        cx.update(|_, cx| c.read(cx).state.is_owner())
    });
    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    h.cx.update(|w, cx| settings.update(cx, |s, cx| s.open(Page::Emoji, w, cx)));
    h.cx.run_until_parked();
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };

    let (upload, rename) = h.cx.update(|_, cx| {
        let inputs = &settings.read(cx).inputs;
        (inputs.emoji_name.clone(), inputs.emoji_rename.clone())
    });
    let name = unique("cat");
    let path = h._dir.0.join("cat.png");
    std::fs::write(
        &path,
        include_bytes!("../../../spikes/desktop-chat/assets/emoji/cat.png"),
    )
    .unwrap();
    click(h.cx, "new-emoji");
    h.cx.update(|w, cx| upload.update(cx, |i, cx| i.set_value(name.clone(), w, cx)));
    h.cx.run_until_parked();
    click(h.cx, "create-emoji");
    h.cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    h.wait_until("stalled upload", |_| upload_started.try_recv().is_ok());
    click(h.cx, "cancel-emoji-upload");
    h.wait_until("aborted upload", |_| upload_closed.try_recv().is_ok());
    let client = h.cx.update(|_, cx| chat.read(cx).client.clone());
    let before = client.tokens();
    client.set_tokens(Tokens {
        token: "expired-for-testing".into(),
        ..before.clone()
    });
    click(h.cx, "create-emoji");
    h.cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    h.wait_until("refresh response", |_| refresh_started.try_recv().is_ok());
    click(h.cx, "cancel-emoji-upload");
    release.send(()).unwrap();
    h.wait_until("rotated session after cancellation", |_| {
        client.tokens().refresh_token != before.refresh_token
    });
    assert_eq!(
        h.cx.update(|_, cx| upload.read(cx).value().to_string()),
        name
    );
    click(h.cx, "create-emoji");
    h.cx.simulate_path_prompt_response(|_| Some(vec![path]));
    let uploaded = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .emojis
                .values()
                .find(|e| e.name == name)
                .cloned()
        })
    };
    h.wait_until("the uploaded emoji", |cx| {
        uploaded(cx).is_some() && cx.debug_bounds("new-emoji").is_some()
    });
    let emoji = uploaded(h.cx).unwrap();

    // A name typed for a new upload never renames an existing emoji.
    click(h.cx, "new-emoji");
    h.cx.update(|w, cx| upload.update(cx, |i, cx| i.set_value("not_this", w, cx)));
    click(h.cx, format!("emoji-rename-{}", emoji.id).leak());
    assert_eq!(
        h.cx.update(|_, cx| rename.read(cx).value().to_string()),
        name
    );
    let renamed = unique("kitty");
    h.cx.update(|w, cx| rename.update(cx, |i, cx| i.set_value(renamed.clone(), w, cx)));
    click(h.cx, "emoji-rename-save");
    h.wait_until("the renamed emoji", |cx| {
        cx.update(|_, cx| c.read(cx).state.emojis[&emoji.id].name == renamed)
    });
    h.wait_until("the row to close", |cx| {
        cx.update(|_, cx| settings.read(cx).renaming_emoji.is_none())
    });
    assert_eq!(
        h.cx.update(|_, cx| upload.read(cx).value().to_string()),
        "not_this"
    );

    // Cancel leaves the name alone.
    click(h.cx, format!("emoji-rename-{}", emoji.id).leak());
    h.cx.update(|w, cx| rename.update(cx, |i, cx| i.set_value("discarded", w, cx)));
    click(h.cx, "emoji-rename-cancel");
    assert!(h.cx.update(|_, cx| settings.read(cx).renaming_emoji.is_none()));
    assert_eq!(
        h.cx.update(|_, cx| c.read(cx).state.emojis[&emoji.id].name.clone()),
        renamed
    );

    // Delete asks first.
    click(h.cx, format!("emoji-rename-{}", emoji.id).leak());
    let delete: &'static str = format!("emoji-delete-{}", emoji.id).leak();
    click(h.cx, delete);
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| c.read(cx).state.emojis.contains_key(&emoji.id)));
    click(h.cx, delete);
    h.cx.simulate_keystrokes("tab enter");
    h.wait_until("the deleted emoji", |cx| {
        cx.update(|_, cx| !c.read(cx).state.emojis.contains_key(&emoji.id))
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn messages_arrive_send_and_survive_a_restart() {
    let mut server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let bob = unique("bob");
    let mut bob_tokens = register(&auth, &rt, &bob);
    let bob_client = rt
        .block_on(Client::connect(auth.clone(), &mut bob_tokens))
        .unwrap();
    let mut bob_events = bob_client.events();

    let (proxy, online) = rt.block_on(signalling_proxy(server.port));
    let mut h = open_app();
    h.sign_in_at(&proxy, &unique("alice"));
    let chat = h.chat_view();
    let voice = h.cx.update(|_, cx| chat.read(cx).voice.clone());
    let (_sounds, cues) = h.sounds(&voice);
    let channel_id = h.cx.update(|_, cx| chat.read(cx).selected).unwrap();
    let shown = |h: &mut Harness, content: &str, what: &str| {
        let c = chat.clone();
        let content = content.to_string();
        h.wait_until(what, |cx| {
            cx.update(|_, cx| {
                c.read(cx)
                    .messages
                    .read(cx)
                    .messages
                    .iter()
                    .any(|m| m.content == content)
            })
        });
    };
    let send = |client: &Client, content: &str| {
        rt.block_on(client.request::<SendMessage>(SendMessageParams {
            channel_id,
            content: content.into(),
            files: vec![],
        }))
        .unwrap()
    };

    // A message from bob arrives in the open channel.
    send(&bob_client, "hello from bob");
    shown(&mut h, "hello from bob", "bob's message");

    // Typing `@` and part of bob's name offers him; accepting inserts the
    // mention token, and sending reaches bob in wire form. New accounts share
    // a default display name, so bob takes his own first.
    rt.block_on(bob_client.request::<UpdateProfile>(UpdateProfileParams {
        name: Some(bob.clone()),
        bio: None,
        banner_color: None,
    }))
    .unwrap();
    let bob_id = bob_client.state().me.id;
    let c = chat.clone();
    h.wait_until("bob's new name", |cx| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .members
                .get(&bob_id)
                .is_some_and(|m| m.name == bob)
        })
    });
    let composer = h.cx.update(|_, cx| chat.read(cx).composer.clone());
    let input = h.cx.update(|_, cx| composer.read(cx).input.clone());
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.focus(window, cx)));
    h.cx.simulate_input(&format!("hi @{}", &bob[..4]));
    let completions = h.cx.update(|_, cx| composer.read(cx).completions());
    assert!(completions.contains(&format!("@{bob}")), "{completions:?}");
    h.cx.update(|window, cx| composer.update(cx, |c, cx| c.accept(window, cx)));
    // A quick emoji goes in at the caret, though the tray takes the focus,
    // and the mention stays a mention.
    h.cx.dispatch_action(gpui_component::input::MoveToStart);
    for selector in ["emoji", "quick-emoji-3"] {
        h.cx.update(|window, _| window.refresh());
        h.cx.run_until_parked();
        let target = h.cx.debug_bounds(selector).unwrap().center();
        h.cx.simulate_click(target, Default::default());
        h.cx.run_until_parked();
    }
    h.cx.update(|window, cx| composer.update(cx, |c, cx| c.submit(window, cx)));
    let sent = format!("🎉hi <@{bob_id}>");
    let received = rt.block_on(async {
        loop {
            match bob_events.recv().await.unwrap() {
                Event::MessageCreated(m) if m.user_id != bob_id => break m,
                _ => {}
            }
        }
    });
    assert_eq!(received.content, sent);
    shown(&mut h, &sent, "my own message");

    // In voice when the server restarts, with its LiveKit.
    let voice_channel = h.cx.update(|_, cx| {
        chat.read(cx)
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .map(|c| c.id)
            .unwrap()
    });
    h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(voice_channel, window, cx)));
    let in_voice = |h: &mut Harness, what: &str| {
        let (c, v) = (chat.clone(), voice.clone());
        h.wait_until(what, |cx| {
            cx.update(|_, cx| {
                v.read(cx).session.is_some()
                    && c.read(cx).state.my_voice().map(|s| s.channel_id) == Some(voice_channel)
            })
        });
    };
    in_voice(&mut h, "the desktop in voice");

    // A message sent while the app is disconnected shows once it reconnects:
    // the server does not replay events, so the app reloads the channel.
    drop(bob_client);
    server.stop();
    let c = chat.clone();
    h.wait_until("reconnecting", |cx| {
        cx.update(|_, cx| c.read(cx).client.status() == Status::Reconnecting)
    });
    // Hold only the desktop offline while Bob sends directly to the restarted server.
    online.send_replace(false);
    server.run();
    let mut bob_tokens = register(&auth, &rt, &bob);
    let bob_client = rt.block_on(Client::connect(auth, &mut bob_tokens)).unwrap();
    send(&bob_client, "sent during the gap");
    assert_eq!(
        h.cx.update(|_, cx| chat.read(cx).client.status()),
        Status::Reconnecting,
        "the app reconnected before bob sent, so this proves nothing"
    );
    online.send_replace(true);
    shown(
        &mut h,
        "sent during the gap",
        "the message sent during the gap",
    );
    // voice.restoreOrJoin puts the desktop back in the same channel.
    in_voice(&mut h, "the desktop back in voice after the restart");
    // and stays there once the old LiveKit session has gone.
    std::thread::sleep(Duration::from_secs(3));
    in_voice(&mut h, "the desktop still in voice");
    // Neither our own post, history loaded on reconnect, nor restoring the
    // call should trigger an extra sound.
    assert_eq!(
        cues.try_iter().collect::<Vec<_>>(),
        [Sound::Message, Sound::Join, Sound::Disconnect]
    );
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn an_owner_picks_a_role_colour_from_a_swatch() {
    let host = OwnServer::start();
    let mut h = open_app();
    h.enter(&host.url(), "owner", false);
    let chat = h.chat_view();
    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    h.cx.update(|w, cx| settings.update(cx, |s, cx| s.open(Page::Roles, w, cx)));
    h.cx.run_until_parked();
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };
    click(h.cx, "create-role");
    h.wait_until("the new role editor", |cx| {
        cx.debug_bounds("role-badge-preview").is_some()
    });
    let id = h.cx.update(|_, cx| settings.read(cx).role.unwrap());

    // A swatch fills the hex field, and Save stores it with the new name.
    let (name, colour) = h.cx.update(|_, cx| {
        let inputs = &settings.read(cx).inputs;
        (inputs.role_name.clone(), inputs.role_color.clone())
    });
    let crew = unique("Crew ");
    h.cx.update(|w, cx| name.update(cx, |i, cx| i.set_value(crew.clone(), w, cx)));
    click(h.cx, "swatch-#70d7aa");
    assert_eq!(
        h.cx.update(|_, cx| colour.read(cx).value().to_string()),
        "#70d7aa"
    );
    click(h.cx, "save-edit");
    h.wait_until("the saved colour", |cx| {
        cx.update(|_, cx| {
            let role = &chat.read(cx).state.roles[&id];
            role.color == "#70d7aa" && role.name == crew
        })
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn preview_opens_the_link_and_leaves_the_message_on_removal() {
    let server = OwnServer::start();
    let mut h = open_app();
    h.sign_in_at(&server.url(), &unique("sam"));
    let chat = h.chat_view();
    let list = h.cx.update(|_, cx| chat.read(cx).messages.clone());
    h.wait_until("history", |cx| cx.update(|_, cx| list.read(cx).loaded));

    // Deliver the events directly so the test never needs an external page.
    let mut message = h.cx.update(|_, cx| Message {
        id: 101,
        channel_id: list.read(cx).channel_id.unwrap(),
        user_id: chat.read(cx).state.me.id,
        content: "https://example.org/track".into(),
        editable: true,
        created_at: 0,
        updated_at: None,
        files: vec![],
        reactions: vec![],
        preview: None,
    });
    let deliver = |h: &mut Harness, event| {
        h.cx.update(|_, cx| list.update(cx, |l, cx| l.apply(&event, cx)));
        h.cx.run_until_parked();
    };
    deliver(&mut h, Event::MessageCreated(message.clone()));
    assert!(h.cx.debug_bounds("preview-101").is_none());
    message.preview = Some(LinkPreview {
        url: message.content.clone(),
        title: "Track alerts".into(),
        site_name: None,
        description: None,
        image: None,
        video: false,
    });
    deliver(&mut h, Event::MessageUpdated(message.clone()));
    assert!(h.cx.debug_bounds("remove-preview-101").is_some());
    let card = h.cx.debug_bounds("preview-101").unwrap();
    h.cx.simulate_click(card.center(), Default::default());
    assert_eq!(
        h.cx.opened_url().as_deref(),
        Some("https://example.org/track")
    );

    message.preview = None;
    deliver(&mut h, Event::MessageUpdated(message.clone()));
    assert!(h.cx.debug_bounds("preview-101").is_none());
    assert_eq!(
        h.cx.update(|_, cx| list.read(cx).messages.last().cloned()),
        Some(message.clone())
    );

    // Only a real mention of me gets the row highlight, even after an edit.
    message.content = format!("hey <@{}>", message.user_id);
    deliver(&mut h, Event::MessageUpdated(message.clone()));
    assert_eq!(
        h.cx.debug_bounds("mention-101").unwrap().size.width,
        gpui::px(2.)
    );
    message.content = format!("`<@{}>`", message.user_id);
    deliver(&mut h, Event::MessageUpdated(message));
    assert!(h.cx.debug_bounds("mention-101").is_none());
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn attachment_removal_keeps_the_rest_of_the_message_for_everyone() {
    let server = OwnServer::start();
    let mut author = open_app();
    author.sign_in_at(&server.url(), "maya");
    let chat = author.chat_view();
    let (client, channel_id) = author.cx.update(|_, cx| {
        let chat = chat.read(cx);
        (chat.client.clone(), chat.selected.unwrap())
    });
    let mut reader = open_app();
    reader.sign_in_at(&server.url(), "lee");
    let chat = reader.chat_view();
    let list = reader.cx.update(|_, cx| chat.read(cx).messages.clone());
    let auth = Auth::new(&server.url());
    let rt = tokio();
    let upload = |name: &str, bytes: &[u8]| {
        rt.block_on(auth.upload(&client.tokens().token, name, bytes.to_vec()))
            .unwrap()
            .id
    };
    let send = |content: &str, files| {
        rt.block_on(client.request::<SendMessage>(SendMessageParams {
            channel_id,
            content: content.into(),
            files,
        }))
        .unwrap()
    };
    let png = include_bytes!("../../../spikes/desktop-chat/assets/emoji/cat.png");
    let post = send(
        "Keep this",
        vec![upload("cat.png", png), upload("note.txt", b"Hi")],
    );
    let remove = |id: i64| -> &'static str { format!("remove-attachment-{id}").leak() };
    let image = remove(post.files[0].id);
    let note = remove(post.files[1].id);
    let download = format!("download-{}", post.files[1].id).leak();
    reader.wait_until("another member can save the file", |cx| {
        cx.debug_bounds(download).is_some()
    });
    assert!(reader.cx.debug_bounds(note).is_none());
    author.cx.simulate_accessibility_activation();
    author.wait_until("attachment controls", |cx| cx.debug_bounds(note).is_some());
    author.accessible("Button", "Remove note.txt");
    author.click(note);
    assert!(!author.cx.did_prompt_for_new_path());
    author.accessible("AlertDialog", "Remove attachment?");
    author.cx.simulate_keystrokes("escape");
    // Enter on the initially focused Cancel must leave the note intact.
    author.click(note);
    author.press_enter();
    let thumbnail = format!("thumbnail-{}", post.files[0].id).leak();
    reader.click(thumbnail);
    reader.wait_until("reader viewing the original", |cx| {
        cx.debug_bounds("original-image").is_some()
    });
    author.click(image);
    author.cx.simulate_keystrokes("tab enter");
    reader.wait_until("only the selected image disappears", |cx| {
        cx.debug_bounds("original-image").is_none()
            && cx.update(|window, cx| {
                !window.has_active_dialog(cx)
                    && list.read(cx).messages.iter().any(|m| {
                        m.id == post.id && m.content == post.content && m.files == post.files[1..]
                    })
            })
    });
    author.wait_until("image control gone", |cx| cx.debug_bounds(image).is_none());
    author.click(note);
    author.cx.simulate_keystrokes("tab enter");
    reader.wait_until("text remains after the last file", |cx| {
        cx.update(|_, cx| {
            list.read(cx)
                .messages
                .iter()
                .any(|m| m.id == post.id && m.content == post.content && m.files.is_empty())
        })
    });

    // Moderators still have whole-message deletion, but only the author sees ×.
    let only = send("", vec![upload("only.txt", b"Only file")]);
    let button = remove(only.files[0].id);
    author.wait_until("file-only message", |cx| cx.debug_bounds(button).is_some());
    let mut owner = open_app();
    owner.enter(&server.url(), "owner", false);
    let delete = format!("delete-{}", only.id).leak();
    owner.wait_until("whole-message deletion", |cx| {
        cx.debug_bounds(delete).is_some()
    });
    assert!(owner.cx.debug_bounds(button).is_none());
    author.click(button);
    author.cx.simulate_keystrokes("tab enter");
    owner.wait_until("file-only message deleted", |cx| {
        cx.debug_bounds(delete).is_none()
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn channel_image_retries_saves_the_original_and_closes_on_access_loss() {
    use ripcord_client::protocol::methods::{UpdateChannel, UpdateChannelParams};
    let server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let mut tokens = register(&auth, &rt, "owner");
    let owner = rt.block_on(Client::connect(auth, &mut tokens)).unwrap();
    let mut reader = open_app();
    reader
        .cx
        .simulate_resize(gpui::size(gpui::px(1120.), gpui::px(760.)));
    reader.sign_in_at(&server.url(), "reader");
    let chat = reader.chat_view();
    let channel_id = reader.cx.update(|_, cx| chat.read(cx).selected.unwrap());
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1613, 971, image::Rgba([6, 82, 137, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let bytes = png.into_inner();
    let upload = rt.block_on(owner.upload("map.png", bytes.clone())).unwrap();
    let post = rt
        .block_on(owner.request::<SendMessage>(SendMessageParams {
            channel_id,
            content: "Route".into(),
            files: vec![upload.id],
        }))
        .unwrap();
    let file = &post.files[0];
    let thumb: &'static str = format!("thumbnail-{}", file.id).leak();
    reader.wait_until("thumbnail", |cx| {
        cx.debug_bounds(thumb)
            .is_some_and(|b| b.size.height < gpui::px(230.))
    });
    let before = reader.cx.debug_bounds(thumb).unwrap();
    // An unavailable original must not silently fall back to the cached thumbnail.
    let stored = server.data.0.join("public").join(&file.name);
    std::fs::remove_file(&stored).unwrap();
    reader.click(thumb);
    reader.wait_until("retry after missing file", |cx| {
        cx.debug_bounds("retry-image").is_some()
    });
    std::fs::write(stored, &bytes).unwrap();
    reader.click("retry-image");
    reader.wait_until("fitted original", |cx| {
        cx.debug_bounds("original-image").is_some()
    });
    let fit = reader.cx.debug_bounds("original-image").unwrap().size;
    assert!(
        fit.width > before.size.width && fit.width <= gpui::px(1120.),
        "fit: {fit:?}"
    );
    reader.click("image-zoom");
    let scale = reader.cx.update(|window, _| window.scale_factor());
    assert_eq!(
        reader
            .cx
            .debug_bounds("original-image")
            .unwrap()
            .size
            .map(|n| n * scale),
        gpui::size(gpui::px(1613.), gpui::px(971.))
    );
    reader.cx.simulate_keystrokes("escape");
    reader.wait_until("return to chat", |cx| {
        cx.debug_bounds("original-image").is_none()
    });
    // Returning keyboard focus adds an inset border around the thumbnail.
    assert_eq!(
        reader.cx.debug_bounds(thumb).unwrap().center(),
        before.center()
    );

    let start_save = |reader: &mut Harness| {
        reader.right_click(thumb);
        assert!(reader.shows_hand("dropdown-option-Save as…"));
        assert!(reader.shows_hand("dropdown-option-Copy image"));
        reader
            .cx
            .simulate_mouse_move(before.center(), None, Default::default());
        reader.cx.simulate_keystrokes("down enter");
        reader.cx.run_until_parked();
        assert!(reader.cx.did_prompt_for_new_path());
    };
    // Change channels with the picker outstanding so cancellation wins deterministically.
    start_save(&mut reader);
    reader.cx.update(|window, cx| {
        chat.update(cx, |c, cx| {
            let other = c
                .ordered_channels()
                .into_iter()
                .find(|c| c.kind == ChannelKind::Text && c.id != channel_id)
                .unwrap()
                .id;
            c.select(Some(other), window, cx);
        });
    });
    assert!(
        reader
            .cx
            .update(|window, cx| window.notifications(cx).is_empty())
    );
    let interrupted = reader._dir.0.join("interrupted.png");
    reader
        .cx
        .simulate_new_path_selection(|_| Some(interrupted.clone()));
    reader.wait_until("interrupted save notification", |cx| {
        cx.update(|window, cx| !window.notifications(cx).is_empty())
    });
    assert!(!interrupted.exists());
    reader
        .cx
        .update(|window, cx| chat.update(cx, |c, cx| c.select(Some(channel_id), window, cx)));
    reader.wait_until("thumbnail after returning", |cx| {
        cx.debug_bounds(thumb).is_some()
    });
    let notices = reader.cx.update(|window, cx| window.notifications(cx));
    start_save(&mut reader);
    reader
        .cx
        .simulate_new_path_selection(|_| Some(server.data.0.join("missing/map.png")));
    reader.wait_until("failed save notification", |cx| {
        cx.update(|window, cx| {
            window
                .notifications(cx)
                .iter()
                .any(|n| !notices.contains(n))
        })
    });
    let saved = reader._dir.0.join("saved.png");
    start_save(&mut reader);
    reader
        .cx
        .simulate_new_path_selection(|_| Some(saved.clone()));
    reader.wait_until("file saved", |_| saved.exists());
    assert_eq!(std::fs::read(saved).unwrap(), bytes);

    reader.click(thumb);
    reader.wait_until("viewer reopened", |cx| {
        cx.debug_bounds("original-image").is_some()
    });
    rt.block_on(owner.request::<UpdateChannel>(UpdateChannelParams {
        channel_id,
        private: Some(true),
        ..Default::default()
    }))
    .unwrap();
    reader.wait_until("channel and viewer hidden together", |cx| {
        cx.debug_bounds(thumb).is_none()
            && cx.debug_bounds("original-image").is_none()
            && cx.update(|window, cx| {
                !window.has_active_dialog(cx) && chat.read(cx).selected != Some(channel_id)
            })
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn attachment_open_hands_only_a_completed_local_copy_to_the_player() {
    let mut h = open_app();
    h.sign_in(&unique("listener"));
    let chat = h.chat_view();
    let (client, list) = h.cx.update(|_, cx| {
        let chat = chat.read(cx);
        (chat.client.clone(), chat.messages.clone())
    });
    let auth = Auth::new(&url());
    let audio = include_bytes!("../../../assets/sounds/message1.mp3");
    let post = tokio().block_on(async {
        let track = auth
            .upload(&client.tokens().token, "demo.MP3", audio.to_vec())
            .await
            .unwrap();
        let note = auth
            .upload(&client.tokens().token, "note.txt", vec![1])
            .await
            .unwrap();
        client
            .request::<SendMessage>(SendMessageParams {
                channel_id: h.cx.update(|_, cx| list.read(cx).channel_id.unwrap()),
                content: "Audio sample".into(),
                files: vec![track.id, note.id],
            })
            .await
            .unwrap()
    });
    let selector = format!("open-media-{}", post.files[0].id).leak();
    h.wait_until("Open for audio", |cx| cx.debug_bounds(selector).is_some());
    assert!(
        h.cx.debug_bounds(format!("open-media-{}", post.files[1].id).leak())
            .is_none()
    );
    let before = client.tokens();
    client.set_tokens(Tokens {
        token: "expired-for-testing".into(),
        ..before.clone()
    });
    h.click(selector);
    h.wait_until("local media handoff", |cx| cx.opened_path().is_some());
    let path = h.cx.opened_path().unwrap();
    assert!(path.starts_with(h._dir.0.join("temporary-media")));
    assert_eq!(path.file_name().unwrap(), "media.mp3");
    assert_eq!(std::fs::read(&path).unwrap(), audio.as_slice());
    assert!(h.cx.opened_url().is_none());
    assert_ne!(client.tokens().refresh_token, before.refresh_token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let folder = path.parent().unwrap().metadata().unwrap();
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);
    }
    let root = h._dir.0.join("temporary-media");
    let saved = root.join("saved.mp3");
    std::fs::write(&saved, audio).unwrap();
    // A concurrent transfer has its own folder. It must not be swept
    // when completed copies age out of the session.
    let partial = root.join("play-pending");
    std::fs::create_dir(&partial).unwrap();
    std::fs::write(partial.join("partial"), b"in progress").unwrap();
    h.click(selector);
    h.wait_until("second handoff", |cx| cx.opened_path().unwrap() != path);
    let second = h.cx.opened_path().unwrap();
    h.click(selector);
    h.wait_until("third handoff", |cx| cx.opened_path().unwrap() != second);
    let third = h.cx.opened_path().unwrap();
    assert!(!path.exists());
    assert!(second.exists() && third.exists() && partial.join("partial").exists());
    h.cx.update(|_, cx| chat.update(cx, |chat, cx| chat.sign_out(cx)));
    h.connect_view();
    assert!(!second.exists() && !third.exists() && !partial.exists());
    std::fs::create_dir(&partial).unwrap();
    let _next_launch = h.relaunch();
    assert!(!partial.exists());
    assert!(saved.exists());
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn attach_edit_react_delete_page_back_and_read() {
    let rt = tokio();
    let auth = Auth::new(&url());
    let mut h = open_app();
    h.sign_in(&unique("mia"));
    let chat = h.chat_view();
    let list = h.cx.update(|_, cx| chat.read(cx).messages.clone());
    let thumbnails = h.cx.update(|_, cx| chat.read(cx).thumbnails.clone());
    let text_channels: Vec<i64> = h.cx.update(|_, cx| {
        chat.read(cx)
            .ordered_channels()
            .into_iter()
            .filter(|c| c.kind == ChannelKind::Text)
            .map(|c| c.id)
            .collect()
    });
    let (channel_id, other_id) = (text_channels[0], text_channels[1]);
    // Draws a frame, so the visible rows load their images.
    let draw = |h: &mut Harness| {
        h.cx.update(|window, _| window.refresh());
        h.cx.run_until_parked();
    };

    // At a narrow width, opening Members must not replace the draft.
    h.cx.simulate_accessibility_activation();
    h.cx.simulate_resize(gpui::size(gpui::px(760.), gpui::px(660.)));
    let composer = h.cx.update(|_, cx| chat.read(cx).composer.clone());
    let input = h.cx.update(|_, cx| composer.read(cx).input.clone());
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.focus(window, cx)));
    h.cx.simulate_input("look");
    draw(&mut h);
    h.cx.simulate_click(
        gpui::point(gpui::px(728.), gpui::px(24.)),
        Default::default(),
    );
    assert!(h.cx.update(|window, cx| window.has_active_sheet(cx)));
    h.cx.simulate_keystrokes("escape");
    assert!(!h.cx.update(|window, cx| window.has_active_sheet(cx)));
    assert_eq!(h.cx.update(|_, cx| composer.read(cx).wire(cx)), "look");

    // Attach portrait and landscape images through the thumbnail cache.
    let png = h._dir.0.join("dot.png");
    std::fs::create_dir_all(&h._dir.0).unwrap();
    image::RgbaImage::from_pixel(3, 4, image::Rgba([255, 0, 0, 255]))
        .save(&png)
        .unwrap();
    // With an access token the server refuses, as after an hour idle, the
    // upload refreshes the tokens and retries on the same HTTP client.
    let client = h.cx.update(|_, cx| chat.read(cx).client.clone());
    let before = client.tokens();
    client.set_tokens(Tokens {
        token: "expired-for-testing".into(),
        ..before.clone()
    });
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.attach(png, window, cx)));
    let c = chat.clone();
    h.wait_until("the upload", |cx| {
        cx.update(|_, cx| c.read(cx).draft.pending.len() == 1)
    });
    assert_ne!(client.tokens().refresh_token, before.refresh_token);
    let note = h._dir.0.join("note.txt");
    let bytes = b"A note with two lines.\r\nSecond line.\n";
    std::fs::write(&note, bytes).unwrap();
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.attach(note, window, cx)));
    h.wait_until("the note upload", |cx| {
        cx.update(|_, cx| c.read(cx).draft.pending.len() == 2)
    });
    let wide = h._dir.0.join("wide.png");
    image::RgbaImage::from_pixel(8, 2, image::Rgba([0, 0, 255, 255]))
        .save(&wide)
        .unwrap();
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.attach(wide, window, cx)));
    h.wait_until("the landscape upload", |cx| {
        cx.update(|_, cx| c.read(cx).draft.pending.len() == 3)
    });
    // After the text field and the emoji button, Send sends both the draft
    // and the files.
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.focus(window, cx)));
    draw(&mut h);
    for label in ["Emoji", "Send message"] {
        h.cx.simulate_keystrokes("tab");
        draw(&mut h);
        let tree: serde_json::Value = h.cx.update(|window, _| {
            serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap()
        });
        let focus = tree["gpui_focus"].as_str().unwrap();
        assert_eq!(tree["nodes"][focus]["aria"]["label"], label);
    }
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    h.cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    h.cx.simulate_event(gpui::KeyUpEvent { keystroke });
    let l = list.clone();
    h.wait_until("the attachment message", |cx| {
        cx.update(|_, cx| {
            l.read(cx)
                .messages
                .iter()
                .any(|m| m.content == "look" && m.files.len() == 3)
        })
    });
    assert!(h.cx.update(|_, cx| chat.read(cx).draft.pending.is_empty()));
    let (id, file_url, portrait, landscape, download) = h.cx.update(|_, cx| {
        let l = list.read(cx);
        let msg = l.messages.iter().find(|m| m.content == "look").unwrap();
        (
            msg.id,
            format!("{}{}", url(), msg.files[0].path()),
            format!("thumbnail-{}", msg.files[0].id).leak(),
            format!("thumbnail-{}", msg.files[2].id).leak(),
            format!("download-{}", msg.files[1].id).leak(),
        )
    });
    let t = thumbnails.clone();
    h.wait_until("both decoded thumbnails", |cx| {
        cx.update(|window, cx| {
            window.refresh();
            t.read(cx).urls().any(|u| u == file_url)
        }) && cx
            .debug_bounds(portrait)
            .is_some_and(|b| b.size.width == gpui::px(180.))
            && cx
                .debug_bounds(landscape)
                .is_some_and(|b| b.size.height == gpui::px(90.))
    });
    let bounds = h.cx.debug_bounds(portrait).unwrap();
    assert_eq!(bounds.size, gpui::size(gpui::px(180.), gpui::px(240.)));
    assert_eq!(
        bounds.origin.x,
        h.cx.debug_bounds("chat-pane").unwrap().origin.x + gpui::px(16. + 40. + 16.)
    );
    let wide = h.cx.debug_bounds(landscape).unwrap();
    assert_eq!(wide.size, gpui::size(gpui::px(360.), gpui::px(90.)));
    assert_eq!(wide.origin.x, bounds.origin.x);
    h.cx.update(|window, cx| window.clear_notifications(cx));
    h.click(download);
    h.cx.simulate_new_path_selection(|_| None);
    h.cx.run_until_parked();
    assert!(h.cx.update(|window, cx| window.notifications(cx).is_empty()));
    let saved = h._dir.0.join("saved.txt");
    h.click(download);
    h.cx.simulate_new_path_selection(|_| Some(saved.clone()));
    h.wait_until("the saved note", |_| saved.exists());
    assert_eq!(std::fs::read(saved).unwrap(), bytes);
    let message = |h: &mut Harness| {
        h.cx.update(|_, cx| list.read(cx).messages.iter().find(|m| m.id == id).cloned())
    };

    // Edit, react to, and delete it.
    h.edit_message(id, "look again");
    h.cx.simulate_keystrokes("enter");
    h.wait_until("the edit", |cx| {
        cx.update(|window, cx| {
            !window.has_active_dialog(cx)
                && l.read(cx)
                    .messages
                    .iter()
                    .any(|m| m.id == id && m.content == "look again" && m.updated_at.is_some())
        })
    });
    h.cx.update(|window, cx| {
        list.update(cx, |l, cx| {
            l.change_reaction(id, "👍".into(), false, window, cx)
        })
    });
    h.wait_until("the reaction", |cx| {
        cx.update(|_, cx| {
            l.read(cx)
                .messages
                .iter()
                .any(|m| m.id == id && m.reactions.len() == 1)
        })
    });
    // A narrower preview still sits directly above its reaction, with the
    // end of the conversation anchored as the row changes height.
    let chip = format!("react-{id}-0").leak();
    draw(&mut h);
    let tail = h.cx.debug_bounds(chip).unwrap().origin.y;
    // At the 640px minimum the 4:1 image gets 332px after the 220px sidebar,
    // avatar, gap and gutters.
    for (width, height) in [(640., 83.), (760., 90.)] {
        h.cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(660.)));
        draw(&mut h);
        let wide = h.cx.debug_bounds(landscape).unwrap();
        assert_eq!(wide.size.height, gpui::px(height));
        assert_eq!(h.cx.debug_bounds(chip).unwrap().origin.y, tail);
        assert_eq!(wide.bottom() + gpui::px(4.), tail);
    }
    h.cx.update(|window, cx| list.update(cx, |l, cx| l.delete(id, window, cx)));
    h.wait_until("the delete", |cx| {
        cx.update(|_, cx| l.read(cx).messages.iter().all(|m| m.id != id))
    });
    assert!(message(&mut h).is_none());

    // A reference-style image names an outside URL: nothing loads from it.
    h.cx.update(|window, cx| {
        chat.update(cx, |c, cx| {
            c.send(
                "![tracker][r]\n\n[r]: http://127.0.0.1:9/x.png".into(),
                window,
                cx,
            )
        })
    });
    h.wait_until("the reference image message", |cx| {
        cx.update(|_, cx| {
            l.read(cx)
                .messages
                .iter()
                .any(|m| m.content.contains("[r]:"))
        })
    });
    for _ in 0..5 {
        draw(&mut h);
        std::thread::sleep(Duration::from_millis(50));
    }
    let public = format!("{}/public/", url());
    h.cx.update(|_, cx| {
        let t = thumbnails.read(cx);
        let outside: Vec<_> = t.urls().filter(|u| !u.starts_with(&public)).collect();
        assert!(outside.is_empty(), "fetched outside /public/: {outside:?}");
    });

    // 60 messages from bob, more than a page: reopening the channel shows
    // the newest page, and paging back adds the rest once each.
    let mut bob_tokens = register(&auth, &rt, &unique("bob"));
    let bob = rt
        .block_on(Client::connect(auth.clone(), &mut bob_tokens))
        .unwrap();
    let page = unique("page");
    for i in 0..60 {
        rt.block_on(bob.request::<SendMessage>(SendMessageParams {
            channel_id,
            content: format!("{page} {i}"),
            files: vec![],
        }))
        .unwrap();
    }
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.select(Some(other_id), window, cx)));
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.select(Some(channel_id), window, cx)));
    h.wait_until("the newest page", |cx| {
        cx.update(|_, cx| !l.read(cx).loading && l.read(cx).messages.len() == 50)
    });
    assert!(h.cx.update(|_, cx| list.read(cx).next_cursor.is_some()));
    h.cx.update(|_, cx| list.update(cx, |l, cx| l.load_older(cx)));
    h.wait_until("the older page", |cx| {
        cx.update(|_, cx| !l.read(cx).loading && l.read(cx).messages.len() > 50)
    });
    let ids: Vec<i64> =
        h.cx.update(|_, cx| list.read(cx).messages.iter().map(|m| m.id).collect());
    let pages = h.cx.update(|_, cx| {
        list.read(cx)
            .messages
            .iter()
            .filter(|m| m.content.starts_with(&page))
            .count()
    });
    assert_eq!(pages, 60);
    let mut unique_ids = ids.clone();
    unique_ids.sort_unstable();
    unique_ids.dedup();
    assert_eq!(unique_ids.len(), ids.len(), "no message twice");

    // A message in the other channel adds one unread; opening it reads it.
    let unread = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .read_states
                .get(&other_id)
                .map_or(0, |r| r.unread_count)
        })
    };
    let before = unread(h.cx);
    let mut carol_tokens = register(&auth, &rt, &unique("carol"));
    let carol = rt
        .block_on(Client::connect(auth, &mut carol_tokens))
        .unwrap();
    rt.block_on(carol.request::<SendMessage>(SendMessageParams {
        channel_id: other_id,
        content: "over here".into(),
        files: vec![],
    }))
    .unwrap();
    h.wait_until("one more unread", |cx| unread(cx) == before + 1);
    // The app marks a channel read only while its window is active.
    h.cx.update(|window, _| window.activate_window());
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.select(Some(other_id), window, cx)));
    h.wait_until("read", |cx| unread(cx) == 0);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn an_owner_confirms_channel_privacy_and_keeps_its_overrides() {
    use ripcord_client::protocol::{
        ChannelPermission, Permission,
        methods::{
            ChannelIdParams, ChannelOverrideSubject, CreateChannel, CreateChannelParams,
            DeleteChannel, GetChannelOverrides, ReorderChannels, ReorderChannelsParams,
            SetChannelOverride, SetChannelOverrideParams, UpdateRole, UpdateRoleParams,
        },
    };
    let host = OwnServer::start();
    let mut member = open_app();
    member.sign_in_at(&host.url(), "reader");
    let reader = member.chat_view();
    let user_id = member.cx.update(|_, cx| reader.read(cx).state.me.id);
    let mut h = open_app();
    h.cx.simulate_resize(gpui::size(gpui::px(1080.), gpui::px(980.)));
    h.enter(&host.url(), "owner", false);
    let chat = h.chat_view();
    let client: Arc<Client> = h.cx.update(|_, cx| chat.read(cx).client.clone());
    let rt = tokio();

    // A legacy text override also grants a voice permission the editor doesn't show.
    let (category_id, role_id) = h.cx.update(|_, cx| {
        let state = &chat.read(cx).state;
        (
            *state.categories.keys().min().unwrap(),
            state.roles.values().find(|r| r.is_default).unwrap().id,
        )
    });
    let channel = rt
        .block_on(client.request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Text,
            name: unique("crew"),
            category_id,
        }))
        .unwrap();
    let id = channel.id;
    let subject = ChannelOverrideSubject {
        channel_id: id,
        role_id: None,
        user_id: Some(user_id),
    };
    rt.block_on(
        client.request::<SetChannelOverride>(SetChannelOverrideParams {
            subject,
            permissions: vec![ChannelPermission::ViewChannel, ChannelPermission::Join],
        }),
    )
    .unwrap();
    let overrides = || {
        rt.block_on(client.request::<GetChannelOverrides>(ChannelIdParams { channel_id: id }))
            .unwrap()
    };
    let before = overrides();
    let private = |h: &mut Harness| {
        h.cx.update(|_, cx| chat.read(cx).state.channels[&id].private)
    };
    h.wait_until("the new channel", |cx| {
        cx.update(|_, cx| chat.read(cx).state.channels.contains_key(&id))
    });
    // Other flows add channels to this category, so put this one first to
    // keep its editor on screen.
    let mut ids: Vec<(i64, i64)> = h.cx.update(|_, cx| {
        let state = &chat.read(cx).state;
        state
            .channels
            .values()
            .filter(|c| c.category_id == Some(category_id) && c.id != id)
            .map(|c| (c.position, c.id))
            .collect()
    });
    ids.sort();
    let channel_ids = std::iter::once(id)
        .chain(ids.into_iter().map(|(_, c)| c))
        .collect();
    rt.block_on(client.request::<ReorderChannels>(ReorderChannelsParams {
        category_id,
        channel_ids,
    }))
    .unwrap();
    h.wait_until("the channel first", |cx| {
        cx.update(|_, cx| {
            let state = &chat.read(cx).state;
            let first = state
                .channels
                .values()
                .filter(|c| c.category_id == Some(category_id))
                .min_by_key(|c| (c.position, c.id));
            first.is_some_and(|c| c.id == id)
        })
    });

    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
    h.cx.update(|w, cx| {
        settings.update(cx, |s, cx| {
            s.open(Page::Channels, w, cx);
            s.edit_channel(id, w, cx);
        })
    });
    h.cx.run_until_parked();
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };

    // A Details draft keeps its own Save action, separate from overrides.
    let topic =
        h.cx.update(|_, cx| settings.read(cx).inputs.channel_topic.clone());
    h.cx.update(|w, cx| topic.update(cx, |i, cx| i.set_value("New description", w, cx)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("save-edit").is_some());
    assert!(h.cx.debug_bounds("channel-private").is_none());
    click(h.cx, "channel-access");
    assert!(h.cx.debug_bounds("save-edit").is_none());

    // Each privacy change asks first. Cancelling changes nothing.
    click(h.cx, "channel-private");
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(!private(&mut h));
    for want in [true, false] {
        click(h.cx, "channel-private");
        h.cx.simulate_keystrokes("tab enter");
        h.wait_until("the privacy change", |cx| {
            cx.update(|_, cx| chat.read(cx).state.channels[&id].private == want)
        });
        assert_eq!(overrides(), before);
    }
    let key = user_id * 2;
    let row = format!("override-{key}").leak();
    let view = format!("override-{key}-ViewChannel").leak();
    let remove = format!("override-delete-{key}").leak();
    h.wait_until("override loaded", |cx| cx.debug_bounds(row).is_some());
    click(h.cx, row);
    click(h.cx, view);
    click(h.cx, "override-cancel");
    assert_eq!(overrides(), before);
    click(h.cx, row);
    // Enter on the initially focused Cancel must not remove the override.
    click(h.cx, remove);
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("enter");
    h.cx.run_until_parked();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(overrides(), before);
    // Clearing the only visible grant must leave no hidden voice grants.
    click(h.cx, view);
    assert_eq!(overrides(), before);
    click(h.cx, "override-apply");
    h.wait_until("text permissions saved", |cx| {
        cx.debug_bounds("add-override").is_some()
    });
    assert!(overrides()[0].permissions.is_empty());
    // Public channels ignore the empty grant, private channels enforce it.
    let check = format!("check-member-{key}").leak();
    for outcome in ["access-Read & send", "access-No access"] {
        click(h.cx, "check-access");
        h.wait_until("member picker", |cx| cx.debug_bounds(check).is_some());
        click(h.cx, check);
        assert!(h.cx.debug_bounds(outcome).is_some());
        if private(&mut h) {
            break;
        }
        h.cx.simulate_keystrokes("escape");
        h.cx.run_until_parked();
        click(h.cx, "channel-private");
        h.cx.simulate_keystrokes("tab enter");
        h.wait_until("private channel", |cx| {
            cx.update(|_, cx| chat.read(cx).state.channels[&id].private)
        });
    }
    click(h.cx, "edit-override");
    click(h.cx, remove);
    h.cx.simulate_keystrokes("tab enter");
    h.wait_until("override removed", |cx| {
        cx.debug_bounds("add-override").is_some()
    });
    assert!(overrides().is_empty());
    click(h.cx, "add-override");
    let role = role_id * 2 + 1;
    let pick = format!("pick-override-{role}").leak();
    h.wait_until("role picker", |cx| cx.debug_bounds(pick).is_some());
    click(h.cx, pick);
    click(h.cx, format!("override-{role}-ViewChannel").leak());
    click(h.cx, format!("override-{role}-SendMessages").leak());
    assert!(overrides().is_empty());
    click(h.cx, "override-apply");
    h.wait_until("role override added", |cx| {
        cx.debug_bounds("add-override").is_some()
    });
    let grants = overrides();
    assert!(grants[0].role_id.is_some());
    assert_eq!(grants[0].permissions.len(), 2);
    assert!(
        grants[0]
            .permissions
            .contains(&ChannelPermission::ViewChannel)
    );
    assert!(
        grants[0]
            .permissions
            .contains(&ChannelPermission::SendMessages)
    );
    // A server role change can alter the result without changing any channel rules.
    rt.block_on(
        client.request::<SetChannelOverride>(SetChannelOverrideParams {
            subject,
            permissions: vec![],
        }),
    )
    .unwrap();
    click(h.cx, "check-access");
    h.wait_until("member picker", |cx| cx.debug_bounds(check).is_some());
    click(h.cx, check);
    click(h.cx, "edit-override");
    click(h.cx, remove);
    h.cx.simulate_accessibility_activation();
    h.cx.run_until_parked();
    let dialog = |cx: &mut VisualTestContext| cx.update(|w, _| w.debug_a11y_tree_json().unwrap());
    assert!(dialog(h.cx).contains("After removal: Read & send"));
    let mut default_role =
        h.cx.update(|_, cx| chat.read(cx).state.roles[&role_id].clone());
    default_role
        .permissions
        .retain(|p| *p != Permission::SendMessages);
    rt.block_on(client.request::<UpdateRole>(UpdateRoleParams {
        role_id,
        name: default_role.name,
        color: default_role.color,
        permissions: default_role.permissions,
    }))
    .unwrap();
    h.wait_until("updated removal summary", |cx| {
        dialog(cx).contains("After removal: Read only")
    });
    click(h.cx, "confirm-admin");
    h.wait_until("personal override removed", |cx| {
        cx.debug_bounds("add-override").is_some()
    });
    assert_eq!(overrides(), grants);
    // Another admin revokes Send while the editor still has the previous grant.
    // Applying a different change must not restore Send, even on a retry.
    click(h.cx, format!("override-{role}").leak());
    click(h.cx, format!("override-{role}-ViewChannel").leak());
    rt.block_on(
        client.request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: ChannelOverrideSubject {
                channel_id: id,
                role_id: Some(role_id),
                user_id: None,
            },
            permissions: vec![ChannelPermission::ViewChannel],
        }),
    )
    .unwrap();
    click(h.cx, "override-apply");
    h.wait_until("stale override rejected", |cx| {
        cx.debug_bounds("reload-overrides").is_some()
    });
    assert!(h.cx.debug_bounds("override-apply").is_none());
    click(h.cx, "reload-overrides");
    h.wait_until("updated grants loaded", |cx| {
        cx.debug_bounds("add-override").is_some()
    });
    assert_eq!(overrides()[0].permissions, [ChannelPermission::ViewChannel]);
    rt.block_on(client.request::<DeleteChannel>(ChannelIdParams { channel_id: id }))
        .unwrap();
}

/// The seat `user_id` holds in the desktop's view of the server, if any.
fn seat(
    h: &mut Harness,
    chat: &Entity<ChatView>,
    user_id: i64,
) -> Option<ripcord_client::protocol::voice::VoiceMember> {
    h.cx.update(|_, cx| chat.read(cx).state.voice.get(&user_id).copied())
}

fn speakers(h: &mut Harness) -> impl Fn() -> ripcord_desktop::media::audio::Playback + use<> {
    let chat = h.chat_view();
    h.cx.update(|_, cx| {
        chat.read(cx)
            .voice
            .read(cx)
            .session
            .as_ref()
            .unwrap()
            .fake_playback_meter()
    })
}

fn audible(h: &mut Harness) {
    let playback = speakers(h);
    let before = playback();
    h.wait_until("audible output", |_| playback().loud >= before.loud + 15);
}

fn silent(h: &mut Harness) {
    let playback = speakers(h);
    let mut start = playback();
    h.wait_until("200 ms of silent output", |_| {
        let now = playback();
        if now.nonzero != start.nonzero {
            start = now;
        }
        now.chunks >= start.chunks + 20
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn listener_mix_keeps_voice_stream_and_master_independent() {
    use gpui::MouseButton;
    use serde_json::Value;

    let server = OwnServer::start();
    let records = |operation: &str| {
        std::fs::read_to_string(server.data.0.join("server.log"))
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .map(|mut row| row["fields"].take())
            .filter(|f| {
                f["username"] == "listener"
                    && f["source"] == "client"
                    && f["operation"] == operation
            })
            .collect::<Vec<_>>()
    };
    let playout = |operation: &str| {
        records(operation)
            .into_iter()
            .filter(|f| f["stage"] == "playback")
            .map(|f| {
                // A successful join retry labels subsequent playback as recovered.
                match (f["reason"].as_str(), f["outcome"].as_str()) {
                    (Some("ok"), Some("success" | "recovered")) => "playing",
                    (Some("muted"), Some("suppressed")) => "suppressed",
                    _ => panic!("unexpected playback diagnostic: {f}"),
                }
            })
            .collect::<Vec<_>>()
    };
    let mut h = open_app();
    h.sign_in_at(&server.url(), "listener");
    let chat = h.chat_view();
    let (room, voice) = h.cx.update(|window, cx| {
        window.activate_window();
        let chat = chat.read(cx);
        let room = chat
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .unwrap();
        (room.id, chat.voice.clone())
    });
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let tokens = register(&auth, &rt, "alex");
    let (conn, _, _events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
    rt.block_on(conn.request::<UpdateProfile>(UpdateProfileParams {
        name: Some("alex".into()),
        ..Default::default()
    }))
    .unwrap();
    let (peer, _) = rt
        .block_on(Peer::join(
            &conn,
            &server.url(),
            room,
            Media {
                mic: Some(440.),
                screen: Some((640, 360)),
                ..Default::default()
            },
        ))
        .unwrap();
    rt.block_on(peer.publish_screen_audio(880.)).unwrap();
    let user = peer.user_id;
    let room_row: &'static str = format!("channel-{room}").leak();
    let mic: &'static str = format!("mute-voice-user-{user}").leak();
    let game: &'static str = format!("mute-stream-user-{user}").leak();
    let voice_cues = |h: &mut Harness| {
        h.accessible("ListItem", "alex, Muted for you");
        h.accessible("Status", "alex, Muted for you");
    };
    let master_cues = |h: &mut Harness| {
        // Both the account strip and the stage explain the silence.
        assert_eq!(h.accessible("Button", "Audio mixer, output muted"), 2);
    };
    h.click(room_row);
    h.wait_until("share available", |cx| {
        cx.update(|_, cx| {
            voice
                .read(cx)
                .video_of(user, TrackSource::Screenshare)
                .is_some()
        })
    });
    audible(&mut h);
    h.wait_until("microphone playback at the API", |_| {
        playout("voice.join") == ["playing"]
    });
    h.cx.simulate_accessibility_activation();
    h.click("stage-mixer");
    let slider =
        h.cx.debug_bounds(format!("volume-voice-user-{user}").leak())
            .unwrap();
    let mut at = slider.center();
    h.cx.simulate_click(at, Default::default()); // no change
    h.cx.run_until_parked();
    h.cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
    for _ in 0..5 {
        at.x += slider.size.width * 0.05;
        h.cx.simulate_mouse_move(at, Some(MouseButton::Left), Default::default());
        h.cx.run_until_parked();
    }
    h.cx.simulate_mouse_up(at, MouseButton::Left, Default::default());
    h.cx.run_until_parked();
    h.cx.simulate_click(slider.center(), Default::default());
    h.cx.run_until_parked();
    h.cx.simulate_keystrokes("end");
    h.click(mic);
    h.accessible("Button", "Unmute alex’s voice at 200%");
    silent(&mut h);
    h.cx.simulate_keystrokes("escape");
    voice_cues(&mut h);
    h.click(format!("tile-watch-screen-{user}").leak());
    audible(&mut h); // Only the stream can be heard.
    h.wait_until("stream playback at the API", |_| {
        playout("voice.streamAudio") == ["playing"]
    });
    h.click("mixer");
    h.click(format!("volume-stream-user-{user}").leak());
    h.click(game);
    h.accessible("Button", "Unmute alex’s stream at 50%");
    let frames =
        h.cx.update(|_, cx| voice.read(cx).session.as_ref().unwrap().subscribe_frames());
    silent(&mut h);
    h.wait_until("video continues with stream muted", |_| {
        frames.has_changed().unwrap()
    });
    h.cx.simulate_keystrokes("escape");
    h.accessible("Status", "Stream muted for you");
    h.click("mixer");
    h.click(mic);
    audible(&mut h); // Only the microphone can be heard.
    h.click("volume-master");
    h.click("mute-master");
    silent(&mut h);
    h.cx.simulate_keystrokes("escape");
    master_cues(&mut h);
    h.click("stage-mixer");
    h.click("mute-master");
    audible(&mut h);
    h.click(mic);
    h.click("mute-master");
    h.cx.simulate_keystrokes("escape");
    let expected = [
        ("mix_voice", "ok"), // one drag, despite five movements
        ("mix_voice", "ok"), // track click sets keyboard focus
        ("mix_voice", "ok"), // keyboard End
        ("mix_voice", "muted"),
        ("mix_stream", "ok"),
        ("mix_stream", "muted"),
        ("mix_voice", "ok"),
        ("mix_master", "ok"),
        ("mix_master", "muted"),
        ("mix_master", "ok"),
        ("mix_voice", "muted"),
        ("mix_master", "muted"),
    ];
    h.wait_until("committed mixer changes at the API", |_| {
        records("voice.mix").len() >= expected.len()
    });
    h.click("stage-voice-leave");
    h.wait_until("seat released", |cx| {
        cx.update(|_, cx| chat.read(cx).state.my_voice().is_none())
    });

    let mut reopened = h.relaunch();
    reopened.chat_view();
    reopened.cx.simulate_accessibility_activation();
    reopened.click(room_row);
    voice_cues(&mut reopened);
    master_cues(&mut reopened);
    reopened.click("stage-mixer");
    reopened.accessible("Button", "Unmute alex’s stream at 50%");
    reopened.accessible("Button", "Unmute alex’s voice at 200%");
    reopened.accessible("Button", "Unmute Master output at 50%");
    reopened.cx.simulate_keystrokes("escape");
    reopened.wait_until("saved mute suppresses playback", |_| {
        playout("voice.join") == ["playing", "suppressed"]
    });
    let changes = records("voice.mix");
    assert_eq!(changes.len(), expected.len());
    let mut traces = std::collections::HashSet::new();
    for (event, (stage, reason)) in changes.iter().zip(expected) {
        assert_eq!(event["stage"], stage);
        assert_eq!(event["reason"], reason);
        assert_eq!(event["channel_id"], room);
        assert!(traces.insert(event["trace_id"].as_str().unwrap()));
        let json = event.to_string();
        for private in ["alex", "user-", "user_id", "percent", "volume"] {
            assert!(!json.contains(private));
        }
    }
    reopened.click("stage-mixer");
    reopened.click("mute-master");
    reopened.cx.simulate_keystrokes("escape");
    reopened.click(format!("tile-watch-screen-{user}").leak());
    reopened.wait_until("independent stream mute", |_| {
        playout("voice.streamAudio") == ["playing", "suppressed"]
    });
    // Keep both sources muted beyond the ten-second media deadline.
    let muted = Instant::now();
    reopened.wait_until("the playback deadline while muted", |_| {
        muted.elapsed() >= Duration::from_secs(11)
    });
    reopened.click("mixer");
    reopened.click(game);
    reopened.wait_until("stream playback resumes", |_| {
        playout("voice.streamAudio") == ["playing", "suppressed", "playing"]
    });
    assert_eq!(playout("voice.join"), ["playing", "suppressed"]);
    reopened.click(mic);
    reopened.wait_until("microphone playback resumes", |_| {
        playout("voice.join") == ["playing", "suppressed", "playing"]
    });
    for operation in ["voice.join", "voice.streamAudio"] {
        for event in records(operation) {
            if event["stage"] == "subscribe" || event["stage"] == "first_audio" {
                assert_ne!(event["outcome"], "failed", "{event}");
            }
        }
    }
    reopened.cx.simulate_keystrokes("escape");
    reopened.click("stage-voice-leave");
}

async fn watcher(events: &mut ripcord_client::Events, joined: bool) {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Event::VoiceWatcher(viewer) = events.next().await.unwrap().event {
                assert_eq!(viewer.joined, joined);
                break;
            }
        }
    })
    .await
    .expect("publisher hears watcher cue");
}

fn video_window(h: &mut Harness, action: &'static str) -> VisualTestContext {
    let before = h.cx.windows();
    h.click(action);
    let after = h.cx.windows();
    assert_eq!(after.len(), before.len() + 1);
    let handle = after.into_iter().find(|w| !before.contains(w)).unwrap();
    let mut video = VisualTestContext::from_window(handle, h.cx);
    video.update(|window, cx| window.simulate_next_frame(cx));
    video.run_until_parked();
    assert!(video.debug_bounds("window-video").is_some());
    video
}

fn voice_viewer(
    url: &str,
) -> (
    Harness,
    i64,
    Entity<ripcord_desktop::voice::Voice>,
    Arc<Client>,
) {
    let mut h = open_app();
    h.sign_in_at(url, "viewer");
    let chat = h.chat_view();
    let (room, voice, client) = h.cx.update(|window, cx| {
        window.activate_window();
        let chat = chat.read(cx);
        let room = chat
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .unwrap();
        (room.id, chat.voice.clone(), chat.client.clone())
    });
    (h, room, voice, client)
}

// Hold the previous buffers so a frozen picture or another tile's wake-up
// can't pass for a fresh frame. The sources have distinct sizes.
fn grid_frames(
    h: &mut Harness,
    voice: &Entity<ripcord_desktop::voice::Voice>,
    expected: &[(i64, TrackSource, usize)],
) {
    let mut last = vec![None::<ripcord_desktop::media::Frame>; expected.len()];
    let mut fresh = vec![0; expected.len()];
    h.wait_until("fresh frames in every remaining tile", |cx| {
        cx.update(|_, cx| {
            let v = voice.read(cx);
            if v.watches.len() != expected.len()
                || v.read(|s| s.watching.len()) != Some(expected.len())
            {
                return false;
            }
            for (i, (watch, &(user, source, width))) in v.watches.iter().zip(expected).enumerate() {
                assert_eq!((watch.user, watch.source), (user, source));
                let Some(frame) = &watch.stage.read(cx).frame else {
                    return false;
                };
                #[cfg(target_os = "macos")]
                let actual = objc2_core_video::CVPixelBufferGetWidth(&frame.0);
                #[cfg(not(target_os = "macos"))]
                let actual: usize = frame.0.size(0).width.into();
                assert_eq!(actual, width);
                if last[i]
                    .as_ref()
                    .is_none_or(|f| !std::ptr::eq(&*f.0, &*frame.0))
                {
                    last[i] = Some(frame.clone());
                    fresh[i] += 1;
                }
            }
            fresh.iter().all(|&n| n >= 5)
        })
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_grid_keeps_two_shares_and_a_camera_independent() {
    use TrackSource::{Camera, Screenshare};
    let server = OwnServer::start();
    let (mut h, room, voice, client) = voice_viewer(&server.url());
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let publisher = |name, size, camera, tone| {
        let tokens = register(&auth, &rt, name);
        let (conn, _, events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
        let (peer, _) = rt
            .block_on(Peer::join(
                &conn,
                &server.url(),
                room,
                Media {
                    screen: Some(size),
                    camera,
                    ..Default::default()
                },
            ))
            .unwrap();
        rt.block_on(peer.publish_screen_audio(tone)).unwrap();
        (peer, conn, events)
    };
    let (alex, _alex_conn, mut a_events) = publisher("alex", (640, 360), Some((320, 240)), 440.);
    let (bea, _bea_conn, mut b_events) = publisher("bea", (480, 270), None, 880.);
    let (a, b) = (alex.user_id, bea.user_id);
    h.click(format!("channel-{room}").leak());
    let a_screen: &'static str = format!("watch-screen-{a}").leak();
    let b_screen: &'static str = format!("watch-screen-{b}").leak();
    let a_camera: &'static str = format!("watch-camera-{a}").leak();
    h.wait_until("all sources available", |cx| {
        [a_screen, b_screen, a_camera]
            .iter()
            .all(|id| cx.debug_bounds(id).is_some())
            && cx.update(|_, cx| voice.read(cx).read(|s| s.videos.len()) == Some(3))
    });
    let frames =
        |h: &mut Harness, expected: &[(i64, TrackSource, usize)]| grid_frames(h, &voice, expected);
    let mute = |h: &mut Harness, user| {
        h.click("stage-mixer");
        h.click(format!("mute-stream-user-{user}").leak());
        h.cx.simulate_keystrokes("escape");
    };
    let first = (a, Screenshare, 640);
    let second = (b, Screenshare, 480);
    let camera = (a, Camera, 320);
    h.click(a_screen);
    h.click(b_screen);
    frames(&mut h, &[first, second]);
    rt.block_on(watcher(&mut a_events, true));
    rt.block_on(watcher(&mut b_events, true));
    mute(&mut h, a);
    audible(&mut h); // Bea only
    mute(&mut h, b);
    silent(&mut h);
    mute(&mut h, a);
    audible(&mut h); // Alex only

    // Moving the picture must keep both decoders and the same stream mixer.
    let pop: &'static str = format!("pop-out-screen-{a}").leak();
    let tile: &'static str = format!("video-screen-{a}").leak();
    let other: &'static str = format!("video-screen-{b}").leak();
    let pin_screen: &'static str = format!("pin-screen-{a}").leak();
    let pin_camera: &'static str = format!("pin-camera-{a}").leak();
    let cam_tile: &'static str = format!("video-camera-{a}").leak();
    h.cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    h.cx.run_until_parked();
    let original = h.cx.debug_bounds(tile).unwrap();
    let stage = h.cx.update(|_, cx| voice.read(cx).watches[0].stage.clone());
    h.click(pin_screen);
    let large = h.cx.debug_bounds(tile).unwrap();
    assert!(large.size.width > original.size.width);
    assert!(large.right() <= h.cx.debug_bounds(other).unwrap().left());
    let click = |video: &mut VisualTestContext, id| {
        let at = video.debug_bounds(id).unwrap().center();
        video.simulate_click(at, Default::default());
        video.run_until_parked();
    };
    let mut video = video_window(&mut h, pop);
    assert!(h.cx.debug_bounds(tile).is_none());
    assert!(h.cx.debug_bounds(other).unwrap().size.width > original.size.width);
    frames(&mut h, &[first, second]);
    click(&mut video, format!("volume-stream-user-{a}").leak());
    click(&mut video, format!("mute-stream-user-{a}").leak());
    silent(&mut h);
    click(&mut video, "window-fps");
    click(&mut video, "window-fullscreen");
    assert!(video.update(|w, _| w.is_fullscreen()));
    frames(&mut h, &[first, second]);
    video.simulate_keystrokes("escape");
    video.run_until_parked();
    assert!(!video.update(|w, _| w.is_fullscreen()));
    // A repeated Escape during fullscreen exit must leave the pop-out open.
    video.simulate_keystrokes("escape");
    video.run_until_parked();
    assert_eq!(h.cx.windows().len(), 2);
    assert!(h.cx.debug_bounds(tile).is_none());
    click(&mut video, "return-video");
    assert_eq!(h.cx.windows().len(), 1);
    assert_eq!(h.cx.debug_bounds(tile), Some(large));
    h.cx.update(|_, cx| {
        assert_eq!(voice.read(cx).watches[0].stage, stage);
        assert!(stage.read(cx).show_fps);
    });
    h.cx.simulate_accessibility_activation();
    h.click("stage-mixer");
    h.accessible("Button", "stream at 50%");
    h.click(format!("mute-stream-user-{a}").leak());
    h.cx.simulate_keystrokes("escape");
    audible(&mut h);

    let mut full = video_window(&mut h, format!("fullscreen-screen-{b}").leak());
    // GPUI's test window models native fullscreen but not macOS borderless mode.
    if !cfg!(target_os = "macos") {
        assert!(full.update(|w, _| w.is_fullscreen()));
    }
    assert!(h.cx.debug_bounds(other).is_none());
    frames(&mut h, &[first, second]);
    full.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert_eq!(h.cx.windows().len(), 1);
    assert_eq!(h.cx.debug_bounds(tile), Some(large));
    let mut full = video_window(&mut h, format!("fullscreen-screen-{a}").leak());
    if cfg!(target_os = "macos") {
        click(&mut full, "window-fullscreen");
    } else {
        full.update(|w, _| w.toggle_fullscreen()); // native exit
    }
    h.cx.run_until_parked();
    assert_eq!(h.cx.windows().len(), 1);
    assert_eq!(h.cx.debug_bounds(tile), Some(large));
    h.click(pin_screen);
    assert_eq!(h.cx.debug_bounds(tile), Some(original));
    let mut video = video_window(&mut h, pop);
    // Native close can happen right after the pop-out drew, before chat redraws.
    // The session's update_in must still deliver frames to the call window.
    let main = h.cx.update(|w, _| w.window_handle());
    video.update(|w, cx| w.draw(cx).clear(cx));
    assert_eq!(
        h.cx.with_window(voice.entity_id(), |w, _| w.window_handle()),
        Some(main)
    );
    video.update(|w, _| w.remove_window()); // native close
    h.cx.run_until_parked();
    assert_eq!(h.cx.debug_bounds(tile), Some(original));
    frames(&mut h, &[first, second]);
    mute(&mut h, b);
    h.click("stage-voice-deafen");
    silent(&mut h);
    frames(&mut h, &[first, second]);
    h.click("stage-voice-deafen");
    audible(&mut h);
    mute(&mut h, b);
    h.click(a_camera);
    frames(&mut h, &[first, second, camera]);
    rt.block_on(watcher(&mut a_events, true));
    // The screen and camera share an owner, but not a pin. Neither moving
    // the pin nor returning a detached video should change the watch order.
    let grid = [tile, other, cam_tile].map(|id| h.cx.debug_bounds(id).unwrap());
    h.click(pin_screen);
    assert_eq!(h.cx.debug_bounds(tile), Some(large));
    h.click(pin_camera);
    assert_eq!(h.cx.debug_bounds(cam_tile), Some(large));
    assert_eq!(h.accessible("Button", "Unpin"), 1);
    let top = h.cx.debug_bounds(tile).unwrap();
    let bottom = h.cx.debug_bounds(other).unwrap();
    assert!(large.right() <= top.left() && top.bottom() <= bottom.top());
    assert!(bottom.bottom() <= large.bottom());
    frames(&mut h, &[first, second, camera]);
    audible(&mut h);
    h.click(pin_camera);
    assert_eq!(
        [tile, other, cam_tile].map(|id| h.cx.debug_bounds(id).unwrap()),
        grid
    );
    // A pin chosen while the old one is detached wins on return.
    h.click(pin_camera);
    let mut detached = video_window(&mut h, format!("pop-out-camera-{a}").leak());
    assert_eq!(h.cx.debug_bounds(tile), Some(original));
    h.click(pin_screen);
    click(&mut detached, "return-video");
    assert_eq!(h.cx.debug_bounds(tile), Some(large));
    assert_eq!(h.accessible("Button", "Unpin"), 1);
    let mut video = video_window(&mut h, pop);
    click(&mut video, "window-stop");
    assert_eq!(h.cx.windows().len(), 1);
    assert_eq!(h.cx.debug_bounds(other), Some(original));
    frames(&mut h, &[second, camera]);
    rt.block_on(watcher(&mut a_events, false));
    silent(&mut h); // A camera must not keep the share's audio alive.
    mute(&mut h, b);
    audible(&mut h);
    h.click(a_camera);
    frames(&mut h, &[second]);
    rt.block_on(watcher(&mut a_events, false));
    h.click(b_screen);
    frames(&mut h, &[]);
    rt.block_on(watcher(&mut b_events, false));
    silent(&mut h);

    // Existing clients replace their one target rather than accumulating it.
    for publisher_id in [Some(a), Some(a), Some(b), None] {
        rt.block_on(client.request::<VoiceWatch>(VoiceWatchParams {
            publisher_id,
            source: VoiceSource::ScreenShare,
        }))
        .unwrap();
    }
    for events in [&mut a_events, &mut b_events] {
        rt.block_on(watcher(events, true));
        rt.block_on(watcher(events, false));
    }

    h.click(a_screen);
    h.click(b_screen);
    frames(&mut h, &[first, second]);
    rt.block_on(watcher(&mut a_events, true));
    rt.block_on(watcher(&mut b_events, true));
    mute(&mut h, b);
    audible(&mut h);
    video_window(&mut h, pop);
    rt.block_on(async { alex.set_muted(Screenshare, true) });
    frames(&mut h, &[second]);
    assert_eq!(h.cx.windows().len(), 1);
    silent(&mut h);
    mute(&mut h, b);
    audible(&mut h);

    // Ending a broadcast closes just that tile without a viewer-leave cue.
    // A later broadcast on the same camera needs a fresh viewing choice.
    h.click(a_camera);
    frames(&mut h, &[second, camera]);
    rt.block_on(watcher(&mut a_events, true));
    h.click(pin_camera);
    assert_eq!(h.cx.debug_bounds(cam_tile), Some(large));
    rt.block_on(async { alex.set_muted(Camera, true) });
    frames(&mut h, &[second]);
    rt.block_on(async { alex.set_muted(Camera, false) });
    h.wait_until("camera available again", |cx| {
        cx.debug_bounds(a_camera).is_some()
            && cx.update(|_, cx| voice.read(cx).video_of(a, Camera).is_some())
    });
    frames(&mut h, &[second]);
    h.click(a_camera);
    frames(&mut h, &[second, camera]);
    rt.block_on(watcher(&mut a_events, true));
    audible(&mut h);
    assert_eq!(h.cx.debug_bounds(other), Some(original));
    h.click(pin_camera);
    video_window(&mut h, format!("pop-out-screen-{b}").leak());
    let mut camera = video_window(&mut h, format!("fullscreen-camera-{a}").leak());
    assert!(
        camera
            .debug_bounds(format!("mute-stream-user-{a}").leak())
            .is_none()
    );
    assert!(h.cx.debug_bounds("watched-video").is_none());
    h.click("stage-voice-leave");
    assert_eq!(h.cx.windows().len(), 1);
    assert!(h.cx.update(|_, cx| voice.read(cx).watches.is_empty()));
    assert!(h.cx.debug_bounds("watched-video").is_none());
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_grid_resumes_after_livekit_restart() {
    use TrackSource::{Camera, Screenshare};
    use ripcord_client::protocol::{Empty, voice::VoiceLeave};

    let server = OwnServer::start();
    let (mut h, room, voice, client) = voice_viewer(&server.url());
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let tokens = register(&auth, &rt, "alex");
    let (conn, _, mut events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
    let (peer, _) = rt
        .block_on(Peer::join(
            &conn,
            &server.url(),
            room,
            Media {
                screen: Some((640, 360)),
                camera: Some((320, 240)),
                ..Default::default()
            },
        ))
        .unwrap();
    let user = peer.user_id;
    h.click(format!("channel-{room}").leak());
    for (name, source) in [("screen", Screenshare), ("camera", Camera)] {
        let button: &'static str = format!("watch-{name}-{user}").leak();
        h.wait_until("published video", |cx| {
            cx.debug_bounds(button).is_some()
                && cx.update(|_, cx| voice.read(cx).video_of(user, source).is_some())
        });
        h.click(button);
    }
    let both = [(user, Screenshare, 640), (user, Camera, 320)];
    grid_frames(&mut h, &voice, &both);
    rt.block_on(watcher(&mut events, true));
    rt.block_on(watcher(&mut events, true));
    let generation = client.generation();
    let sids = || [Screenshare, Camera].map(|s| peer.published_track(s).unwrap().sid());
    let before = sids();
    // Only this disposable server's media child. Both Ripcord seats stay up.
    let pid_file = server.data.0.join("livekit-server.pid");
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid > 1);
    #[cfg(unix)]
    let killed = std::process::Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status();
    #[cfg(windows)]
    let killed = std::process::Command::new("taskkill")
        .args(["/pid", &pid.to_string(), "/f"])
        .status();
    assert!(killed.unwrap().success());
    h.wait_until("server cleared both video flags", |_| {
        let state = client.state().voice[&user].state;
        !state.sharing_screen && !state.webcam_enabled
    });
    h.wait_until("both replacement publications", |cx| {
        cx.update(|_, cx| {
            let v = voice.read(cx);
            assert_eq!(
                v.watches.len(),
                2,
                "lost the viewer's choices during restart"
            );
            [Screenshare, Camera]
                .into_iter()
                .zip(&before)
                .all(|(source, old)| v.video_of(user, source).is_some_and(|sid| sid != *old))
        })
    });
    grid_frames(&mut h, &voice, &both);
    assert_eq!(client.generation(), generation);
    assert_eq!(client.status(), Status::Connected);
    assert_ne!(before, sids());

    // Recovery must be silent, but the next explicit stop must still cue.
    let camera = format!("watch-camera-{user}").leak();
    h.wait_until("camera live again on the server", |_| {
        client.state().voice[&user].state.webcam_enabled
    });
    h.click(camera);
    grid_frames(&mut h, &voice, &both[..1]);
    rt.block_on(watcher(&mut events, false));
    h.click(camera);
    grid_frames(&mut h, &voice, &both);
    rt.block_on(watcher(&mut events, true));

    // A source that disappears without a mute gets a bounded republish
    // window of its own. The recovered camera must not time out with it.
    rt.block_on(peer.unpublish(Screenshare)).unwrap();
    h.wait_until("screen missing while still seated", |cx| {
        cx.update(|_, cx| {
            let v = voice.read(cx);
            v.video_of(user, Screenshare).is_none() && v.watches[0].stage.read(cx).frame.is_none()
        })
    });
    h.cx.executor().advance_clock(Duration::from_secs(44));
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| voice.read(cx).watches.len()), 2);
    h.cx.executor().advance_clock(Duration::from_secs(2));
    grid_frames(&mut h, &voice, &both[1..]);
    rt.block_on(conn.request::<VoiceLeave>(Empty {})).unwrap();
    h.wait_until("publisher departure removes the camera", |cx| {
        cx.update(|_, cx| voice.read(cx).watches.is_empty())
    });
    h.click("stage-voice-leave");
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_stage_keeps_chat_and_watched_media() {
    // Keep live frame delivery independent of the channels and members other flows add.
    let server = OwnServer::start();
    let url = server.url();
    let mut h = open_app();
    h.use_windows_frame();
    h.sign_in_at(&url, &unique("stage"));
    let chat = h.chat_view();
    let (text, room, input, voice) = h.cx.update(|window, cx| {
        window.activate_window();
        let chat = chat.read(cx);
        let room = chat
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .unwrap();
        (
            chat.selected.unwrap(),
            room.id,
            chat.composer.read(cx).input.clone(),
            chat.voice.clone(),
        )
    });
    let room_row: &'static str = format!("channel-{room}").leak();
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value("Unsent", window, cx)));
    h.click(room_row);
    h.wait_until("the stage and local media", |cx| {
        cx.debug_bounds("voice-stage").is_some()
            && cx.update(|_, cx| voice.read(cx).session.is_some())
    });
    assert!(h.cx.debug_bounds("chat-pane").is_none());
    h.click("stage-voice-mute");
    assert!(h.cx.update(|_, cx| voice.read(cx).mic_muted));

    // Expired picker tokens must not select a different source or publish.
    h.cx.simulate_accessibility_activation();
    let sources = vec![
        Source {
            source: ShareSource::Display(0),
            name: "Main display".into(),
            owner: None,
        },
        Source {
            source: ShareSource::Window(0),
            name: "Notes".into(),
            owner: None,
        },
    ];
    let sources = Sources {
        pictures: sources,
        apps: vec![(17, "Music".into())],
    };
    h.cx.update(|window, cx| open_picker(voice.downgrade(), sources, window, cx));
    h.accessible("Button", "Share audio: No audio");
    h.click("share-audio");
    h.cx.simulate_keystrokes("down down enter");
    h.accessible("Button", "Share audio: System audio");
    h.click("share-source-0");
    h.accessible("Button", "Share entire screen");
    h.cx.simulate_keystrokes("tab");
    h.press_enter();
    h.accessible("Button", "Share window");
    h.wait_until("unavailable window", |cx| {
        cx.debug_bounds("share-unavailable").is_some()
    });
    h.click("share-start");
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(h.cx.debug_bounds("share-preview").is_none());
    h.accessible("Button", "Resolution: 1080p");
    h.accessible("Button", "FPS: 60");
    h.cx.simulate_keystrokes("tab tab");
    h.press_enter();
    h.cx.simulate_keystrokes("down down down enter");
    h.accessible("Button", "FPS: 120");
    h.click("share-resolution");
    h.cx.simulate_keystrokes("down enter");
    h.accessible("Button", "Resolution: 720p");
    h.accessible("Button", "FPS: 120");
    h.click("share-resolution");
    h.cx.simulate_keystrokes("down down down enter");
    h.accessible("Button", "Resolution: 1440p");
    h.accessible("Button", "FPS: 60");
    h.click("share-fps");
    h.cx.simulate_keystrokes("down enter");
    h.accessible("Button", "FPS: 30");
    h.accessible("Button", "Share window");
    h.accessible("Button", "Share audio: System audio");
    h.cx.simulate_keystrokes("tab tab");
    h.press_enter();
    h.cx.update(|window, cx| {
        assert!(!window.has_active_dialog(cx));
        let v = voice.read(cx);
        assert_eq!(v.prefs.share_preset, ripcord_desktop::media::P1440_30);
        assert!(v.share_name.is_none());
    });

    let rt = tokio();
    let auth = Auth::new(&url);
    let tokens = register(&auth, &rt, &unique("speaker"));
    let (conn, _, _events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
    let (peer, _) = rt
        .block_on(Peer::join(
            &conn,
            &url,
            room,
            Media {
                mic: Some(440.),
                camera: Some((320, 240)),
                screen: Some((640, 360)),
                ..Default::default()
            },
        ))
        .unwrap();
    let user = peer.user_id;
    let tile: &'static str = format!("voice-tile-{user}").leak();
    h.wait_until("speaker on stage and in sidebar", |cx| {
        cx.debug_bounds(tile).is_some()
            && cx.update(|window, cx| {
                let online = ripcord_desktop::theme::palette(cx).online;
                window
                    .painted_quads()
                    .iter()
                    .filter(|q| q.border_color == online)
                    .count()
                    >= 2
                    && voice.read(cx).speaking(user)
            })
    });
    rt.block_on(conn.request::<SendMessage>(SendMessageParams {
        channel_id: text,
        content: "While on stage".into(),
        files: vec![],
    }))
    .unwrap();
    let unread = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            chat.read(cx)
                .state
                .read_states
                .get(&text)
                .map_or(0, |r| r.unread_count)
        })
    };
    h.wait_until("chat behind the stage has unread messages", |cx| {
        unread(cx) > 0
    });
    for (button, source) in [
        (format!("tile-watch-camera-{user}"), TrackSource::Camera),
        (format!("watch-screen-{user}"), TrackSource::Screenshare),
    ] {
        let button: &'static str = button.leak();
        h.wait_until("watch action", |cx| {
            cx.debug_bounds(button).is_some()
                && cx.update(|_, cx| voice.read(cx).video_of(user, source).is_some())
        });
        h.click(button);
        h.wait_until("selected stream playing", |cx| {
            cx.update(|_, cx| {
                voice.read(cx).watches.iter().any(|w| {
                    w.user == user && w.source == source && w.stage.read(cx).frame.is_some()
                })
            })
        });
    }
    let camera: &'static str = format!("video-camera-{user}").leak();
    let screen: &'static str = format!("video-screen-{user}").leak();
    h.cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(760.)));
    h.cx.run_until_parked();
    assert!(
        h.cx.debug_bounds(camera).unwrap().right() <= h.cx.debug_bounds(screen).unwrap().left()
    );
    h.click(format!("stage-fps-camera-{user}").leak());
    h.cx.update(|_, cx| {
        let watches = &voice.read(cx).watches;
        assert_eq!(watches.len(), 2);
        assert!(watches[0].stage.read(cx).show_fps);
        assert!(!watches[1].stage.read(cx).show_fps);
    });
    // Moving between the grid and the large tile must keep the button focused.
    let original = h.cx.debug_bounds(camera).unwrap();
    h.cx.update(|window, cx| window.blur(cx));
    h.tab_to(|label| label.starts_with("Pin ") && label.ends_with("camera"));
    h.press_enter();
    assert!(h.cx.debug_bounds(camera).unwrap().size.width > original.size.width);
    h.press_enter();
    assert_eq!(h.cx.debug_bounds(camera), Some(original));
    h.press_enter();
    // A short stage should scroll the thumbnails, not shrink the pin to its toolbar.
    let extra = register(&auth, &rt, &unique("extra"));
    let (other, _, _events) = rt.block_on(auth.connect(&extra.token)).unwrap();
    let (share, _) = rt
        .block_on(Peer::join(
            &other,
            &url,
            room,
            Media {
                screen: Some((480, 270)),
                ..Default::default()
            },
        ))
        .unwrap();
    let watch: &'static str = format!("watch-screen-{}", share.user_id).leak();
    let last: &'static str = format!("video-screen-{}", share.user_id).leak();
    h.wait_until("third stream available", |cx| {
        cx.debug_bounds(watch).is_some()
    });
    h.click(watch);
    h.wait_until("third stream in the grid", |cx| {
        cx.debug_bounds(last).is_some()
    });
    h.click("open-settings");
    h.click("page-Appearance");
    h.click("zoom-150");
    h.click("apply-preview");
    h.cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(480.)));
    h.cx.run_until_parked();
    // Even with both fixed bars, leave room to edit the form and control the call.
    h.click("page-My account");
    h.cx.update(|w, cx| {
        let name = chat
            .read(cx)
            .settings
            .as_ref()
            .unwrap()
            .read(cx)
            .inputs
            .name
            .clone();
        name.update(cx, |i, cx| i.set_value("Draft", w, cx));
    });
    h.cx.run_until_parked();
    let form = h.cx.debug_bounds("settings-viewport").unwrap();
    let cancel = h.cx.debug_bounds("cancel-profile").unwrap();
    let leave = h.cx.debug_bounds("stage-voice-leave").unwrap();
    assert!(form.size.height >= gpui::px(150.) && form.bottom() <= cancel.top());
    assert!(
        leave.top() >= cancel.bottom()
            && leave.right() <= gpui::px(640.)
            && leave.bottom() <= gpui::px(480.)
    );
    h.click("cancel-profile");
    h.click("back-to-chat");
    let pin = h.cx.debug_bounds(camera).unwrap();
    let first = h.cx.debug_bounds(screen).unwrap();
    let stage = h.cx.debug_bounds("watched-video").unwrap();
    assert!(pin.size.height > first.size.height, "{pin:?} vs {first:?}");
    assert!(first.bottom() <= stage.bottom());
    h.cx.update(|window, cx| window.blur(cx));
    h.tab_to(|label| label.starts_with("Unpin ") && label.ends_with("camera"));
    h.cx.simulate_event(gpui::ScrollEvent {
        position: first.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-500.))),
        ..Default::default()
    });
    h.cx.run_until_parked();
    assert_eq!(h.cx.debug_bounds(camera), Some(pin));
    let revealed = h.cx.debug_bounds(last).unwrap();
    assert!(revealed.top() >= pin.bottom() && revealed.bottom() <= stage.bottom());
    // Unpinning must reveal the focused tile, not inherit the thumbnail offset.
    h.press_enter();
    let returned = h.cx.debug_bounds(camera).unwrap();
    assert!(returned.top() >= stage.top() && returned.bottom() <= stage.bottom());
    h.press_enter();
    assert_eq!(h.cx.debug_bounds(camera), Some(pin));
    assert!(unread(h.cx) > 0);
    h.click("back-to-chat");
    h.wait_until("visible chat marked read", |cx| unread(cx) == 0);
    assert_eq!(h.cx.update(|_, cx| input.read(cx).value()), "Unsent");
    h.cx.update(|w, cx| input.update(cx, |i, cx| i.set_value("a\nb\nc\nd\ne\nf", w, cx)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("composer-bar").unwrap().bottom() <= gpui::px(480.));
    let missing = h._dir.0.join("missing.png");
    h.cx.update(|w, cx| chat.update(cx, |c, cx| c.attach(missing, w, cx)));
    h.wait_until("failed upload beside draft", |cx| {
        cx.debug_bounds("dismiss-upload-0").is_some()
    });
    let bar = h.cx.debug_bounds("composer-bar").unwrap();
    assert!(bar.bottom() <= gpui::px(480.), "{bar:?}");
    h.click("dismiss-upload-0");
    h.cx.update(|w, cx| input.update(cx, |i, cx| i.set_value("Unsent", w, cx)));

    // When both tracks overflow, paging the thumbnails must leave the pin still.
    h.cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(565.)));
    h.cx.run_until_parked();
    let stack = h.cx.debug_bounds("watched-video").unwrap();
    let pin = h.cx.debug_bounds(camera).unwrap();
    let old_top = h.cx.debug_bounds(last).unwrap().top();
    let track = gpui::point(stack.right() - gpui::px(4.), pin.bottom() + gpui::px(16.));
    h.cx.simulate_click(track, Default::default());
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds(last).unwrap().top() > old_top);
    assert_eq!(h.cx.debug_bounds(camera), Some(pin));
    let track = gpui::point(stack.left() + gpui::px(4.), stack.bottom() - gpui::px(11.));
    h.cx.simulate_click(track, Default::default());
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds(camera).unwrap().top() < pin.top());

    // Reopen the stage with the room row above the fold.
    h.cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(1100.)));
    h.click(room_row);
    assert!(h.cx.debug_bounds("voice-stage").is_some());
    h.click(format!("stop-watching-screen-{}", share.user_id).leak());
    assert!(h.cx.debug_bounds(last).is_none());
    h.cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(480.)));

    // With a pin, a second watch and both outgoing sources at 150%, the
    // previews must still leave room for the call controls.
    h.cx.update(|_, cx| {
        voice.update(cx, |v, _| {
            use ripcord_desktop::media::{Cmd, P720_30};
            let session = v.session.as_ref().unwrap();
            session.send(Cmd::Camera(Some("ripcord:synthetic".into())));
            session.send(Cmd::Share(Some((
                ShareSource::Synthetic,
                ShareSound::Off,
                P720_30,
            ))));
        })
    });
    h.wait_until("both local previews on stage", |cx| {
        cx.debug_bounds("camera-preview").is_some() && cx.debug_bounds("screen-preview").is_some()
    });
    for id in ["stop-camera", "stop-sharing", "stage-voice-leave"] {
        let bounds = h.cx.debug_bounds(id).unwrap();
        assert!(
            bounds.right() <= gpui::px(640.) && bounds.bottom() <= gpui::px(480.),
            "{id}: {bounds:?}"
        );
    }
    h.click("toggle-previews");
    h.cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    h.cx.run_until_parked();
    h.click("back-to-chat");
    assert_eq!(h.cx.update(|_, cx| input.read(cx).value()), "Unsent");
    assert!(h.cx.debug_bounds("watched-video").is_some());
    assert!(h.cx.debug_bounds("chat-pane").is_some());
    h.accessible("Button", "Show your previews");
    h.accessible("Button", "Stop camera");
    h.accessible("Button", "Stop sharing");
    assert!(h.cx.debug_bounds("camera-preview").is_none());
    assert!(h.cx.debug_bounds("screen-preview").is_none());

    // At 150%, scroll the attachments rather than push Send below the window.
    h.click("toggle-previews");
    h.cx.simulate_resize(gpui::size(gpui::px(960.), gpui::px(480.)));
    let paths = (1..=3)
        .map(|i| {
            let path = h._dir.0.join(format!("notes-{i}.txt"));
            std::fs::write(&path, format!("Note {i}")).unwrap();
            path
        })
        .collect();
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.attach_paths(paths, window, cx)));
    h.wait_until("three attachments alongside both previews", |cx| {
        cx.debug_bounds("camera-preview").is_some()
            && cx.debug_bounds("screen-preview").is_some()
            && cx.update(|_, cx| chat.read(cx).draft.pending.len() == 3)
    });
    for id in [
        "stop-camera",
        "stop-sharing",
        "send-message",
        "composer-bar",
    ] {
        let bounds = h.cx.debug_bounds(id).unwrap();
        assert!(
            bounds.right() <= gpui::px(960.) && bounds.bottom() <= gpui::px(480.),
            "{id}: {bounds:?}"
        );
    }
    // A full-length draft must still leave room to remove a file and send.
    let draft = "One\nTwo\nThree\nFour\nFive\nSix\nSeven\nEight";
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(draft, window, cx)));
    h.cx.run_until_parked();
    let bar = h.cx.debug_bounds("composer-bar").unwrap();
    let first_file = h.cx.debug_bounds("remove-pending-0").unwrap();
    assert!(bar.bottom() <= gpui::px(480.) && first_file.bottom() <= bar.top());
    h.cx.simulate_event(gpui::ScrollEvent {
        position: first_file.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-500.))),
        ..Default::default()
    });
    h.cx.run_until_parked();
    for id in ["remove-pending-2", "remove-pending-1"] {
        assert!(
            h.cx.debug_bounds(id).unwrap().bottom()
                <= h.cx.debug_bounds("composer-bar").unwrap().top()
        );
        h.click(id);
    }
    h.click("send-message");
    h.wait_until("all eight lines and the remaining file sent", |cx| {
        cx.update(|_, cx| {
            let chat = chat.read(cx);
            chat.draft.pending.is_empty()
                && chat
                    .messages
                    .read(cx)
                    .messages
                    .iter()
                    .any(|m| m.content == draft && m.files.len() == 1)
        })
    });
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value("Unsent", window, cx)));
    h.click("toggle-previews");
    h.cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    h.cx.run_until_parked();
    h.click("open-settings");
    h.click("page-Appearance");
    h.click("restore-defaults");
    h.click("apply-preview");
    h.click("back-to-chat");
    h.click("stop-camera");
    h.wait_until("only the share is live", |cx| {
        cx.debug_bounds("stop-camera").is_none() && cx.debug_bounds("stop-sharing").is_some()
    });
    h.click("toggle-previews");
    h.wait_until("screen preview in chat", |cx| {
        cx.debug_bounds("screen-preview").is_some()
    });
    h.click("stop-sharing");
    h.wait_until("both local sources stopped", |cx| {
        cx.debug_bounds("self-view").is_none()
    });
    h.cx.simulate_resize(gpui::size(gpui::px(680.), gpui::px(760.)));
    h.cx.run_until_parked();
    let large = h.cx.debug_bounds(camera).unwrap();
    let small = h.cx.debug_bounds(screen).unwrap();
    assert!(large.bottom() <= small.top() && large.size.height > small.size.height);
    h.click(format!("pin-screen-{user}").leak());
    assert_eq!(h.cx.debug_bounds(screen), Some(large));
    assert_eq!(h.cx.debug_bounds(camera), Some(small));
    let pop: &'static str = format!("pop-out-camera-{user}").leak();
    let mut video = video_window(&mut h, pop);
    video.update(|w, _| w.remove_window());
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("chat-pane").is_some());
    let mut full = video_window(&mut h, format!("fullscreen-camera-{user}").leak());
    full.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("chat-pane").is_some());

    // Only the explicit return action navigates away from chat.
    let return_to_call = |video: &mut VisualTestContext| {
        video.update(|w, _| w.activate_window());
        let at = video.debug_bounds("return-video").unwrap().center();
        video.simulate_click(at, Default::default());
        video.run_until_parked();
    };
    let mut video = video_window(&mut h, pop);
    return_to_call(&mut video);
    assert!(h.cx.update(|w, cx| cx.active_window() == Some(w.window_handle())));
    assert!(h.cx.debug_bounds("voice-stage").is_some());
    assert_eq!(h.cx.update(|_, cx| input.read(cx).value()), "Unsent");

    // With both streams detached, participant tiles offer to stop each watch.
    let mut video = video_window(&mut h, pop);
    video_window(&mut h, format!("pop-out-screen-{user}").leak());
    h.accessible("Button", "Stop watching camera:");
    h.accessible("Button", "Stop watching screen:");
    h.click(format!("tile-watch-screen-{user}").leak());
    assert_eq!(h.cx.windows().len(), 2);
    h.accessible("Button", "Watch screen:");
    h.click(format!("tile-watch-screen-{user}").leak());
    h.click("back-to-chat");
    h.click(format!("stop-watching-screen-{user}").leak());
    assert!(h.cx.debug_bounds(screen).is_none());

    h.click("open-settings");
    let name = h.cx.update(|w, cx| {
        let settings = chat.read(cx).settings.as_ref().unwrap().read(cx);
        let name = settings.inputs.name.clone();
        name.update(cx, |i, cx| i.set_value("Unsaved", w, cx));
        name
    });
    return_to_call(&mut video);
    assert!(
        h.cx.update(
            |w, cx| w.has_active_dialog(cx) && cx.active_window() == Some(w.window_handle())
        )
    );
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert_eq!(h.cx.windows().len(), 2);
    assert_eq!(h.cx.update(|_, cx| name.read(cx).value()), "Unsaved");
    return_to_call(&mut video);
    h.cx.simulate_keystrokes("tab enter");
    h.cx.run_until_parked();
    assert_eq!(h.cx.windows().len(), 1);
    assert!(h.cx.debug_bounds("voice-stage").is_some());
    assert!(h.cx.debug_bounds(screen).is_none());
    assert!(h.cx.debug_bounds(camera).is_some());
    let mut video = video_window(&mut h, pop);
    h.click("open-settings");
    return_to_call(&mut video);
    assert_eq!(h.cx.windows().len(), 1);
    assert!(h.cx.debug_bounds("voice-stage").is_some());
    assert_eq!(h.cx.update(|_, cx| input.read(cx).value()), "Unsent");
    h.click(format!("watch-camera-{user}").leak());
    assert!(h.cx.debug_bounds(tile).is_some());
    h.click("stage-voice-leave");
    h.wait_until("leave returns to chat", |cx| {
        cx.debug_bounds("chat-pane").is_some()
            && cx.update(|_, cx| chat.read(cx).state.my_voice().is_none())
    });
    let mut restarted = h.relaunch();
    let chat = restarted.chat_view();
    restarted.cx.update(|_, cx| {
        let voice = chat.read(cx).voice.read(cx);
        assert_eq!(voice.prefs.share_preset, ripcord_desktop::media::P1440_30);
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn join_voice_talk_mute_deafen_share_and_watch() {
    // The mic is a tone (`RIPCORD_FAKE_AUDIO=1`, set by e2e.sh) and the share
    // the synthetic source, so this runs headless.
    assert_eq!(
        std::env::var("RIPCORD_FAKE_AUDIO").as_deref(),
        Ok("1"),
        "run with RIPCORD_FAKE_AUDIO=1"
    );
    let mut h = open_app();
    let vera = unique("verahear");
    h.sign_in(&vera);
    let chat = h.chat_view();
    let (me, channel_id) = h.cx.update(|_, cx| {
        let chat = chat.read(cx);
        let channel = chat
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .map(|c| c.id)
            .expect("the seed has voice channels");
        (chat.state.me.id, channel)
    });
    let voice = h.cx.update(|_, cx| chat.read(cx).voice.clone());

    // Account controls are available before a call, including the combined
    // unmute/undeafen action. Leave the mic open for the peer below.
    h.click("voice-deafen");
    assert!(h.cx.update(|_, cx| voice.read(cx).deafened));
    h.click("voice-mute");
    h.cx.update(|_, cx| {
        let voice = voice.read(cx);
        assert!(!voice.deafened && !voice.mic_muted && voice.channel_id.is_none());
    });
    let (_sounds, cues) = h.sounds(&voice);

    // Joining takes a seat and connects media. The cue answers the click at
    // once, while the app still shows that it is connecting.
    h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(channel_id, window, cx)));
    assert_eq!(cues.try_iter().collect::<Vec<_>>(), [Sound::Join]);
    let (joining, session) =
        h.cx.update(|_, cx| (voice.read(cx).joining, voice.read(cx).session.is_some()));
    assert!(joining && !session, "the cue came before the network");
    h.wait_until("the desktop in voice", |cx| {
        cx.update(|_, cx| voice.read(cx).session.is_some())
    });
    h.wait_until("the desktop's seat", |cx| {
        cx.update(|_, cx| chat.read(cx).state.my_voice().map(|v| v.channel_id)) == Some(channel_id)
    });
    let panel = h.cx.debug_bounds("voice-panel").unwrap();
    for id in ["voice-share", "voice-camera"] {
        let width = h.cx.debug_bounds(id).unwrap().size.width;
        assert!(
            width > panel.size.width * 0.4,
            "{id}: {width:?} in {panel:?}"
        );
    }

    // Another participant hears the desktop, and the desktop sees them speak.
    let rt = tokio();
    let auth = Auth::new(&url());
    let tokens = register(&auth, &rt, &unique("walt"));
    let (walt_conn, _, mut events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
    let (walt, _) = rt
        .block_on(Peer::join(
            &walt_conn,
            &url(),
            channel_id,
            Media {
                mic: Some(440.0),
                screen: Some((640, 360)),
                ..Default::default()
            },
        ))
        .unwrap();
    let walt_id = walt.user_id;
    rt.block_on(walt.wait_received(
        me,
        TrackSource::Microphone,
        WAIT,
        "the desktop's tone",
        |r| r.peak > 1000,
    ))
    .unwrap();
    h.wait_until("walt speaking", |cx| {
        cx.update(|_, cx| voice.read(cx).speaking(walt_id))
    });
    // Speaking can precede both the second RTP sample and the batch flush.
    // Keep the app in the call until its playback record reaches the API.
    if let Ok(log) = std::env::var("RIPCORD_E2E_SERVER_LOG") {
        let user = format!(r#""username":"{vera}""#);
        h.wait_until("desktop voice.join playback at the API", |_| {
            std::fs::read_to_string(&log)
                .unwrap()
                .lines()
                .rev()
                .any(|line| {
                    line.contains(&user)
                        && line.contains(r#""operation":"voice.join""#)
                        && line.contains(r#""stage":"playback""#)
                })
        });
    }
    h.wait_until("walt's stream announced", |cx| {
        cx.update(|_, cx| {
            chat.read(cx)
                .state
                .voice
                .get(&walt_id)
                .is_some_and(|s| s.state.sharing_screen)
        })
    });
    assert_eq!(
        cues.try_iter().collect::<Vec<_>>(),
        [Sound::Join, Sound::StreamStarted],
        "connecting adds no second cue; walt's join is his own"
    );
    assert!(seat(&mut h, &chat, walt_id).is_some_and(|s| s.channel_id == channel_id));

    // Mute and deafen reach the server; undeafening respects push-to-mute.
    let my_state = |h: &mut Harness| seat(h, &chat, me).map(|s| s.state).unwrap_or_default();
    h.click("voice-mute");
    let c = chat.clone();
    h.wait_until("muted on the server", |cx| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .my_voice()
                .is_some_and(|v| v.state.mic_muted)
        })
    });

    // Overrides are silent and independent of the button's resting state.
    h.cx.simulate_accessibility_activation();
    let hold = |h: &mut Harness, talk, mute, live, action: &str| {
        h.cx.update(|_, cx| voice.update(cx, |v, cx| v.set_push_held(Held { talk, mute }, cx)));
        assert_eq!(h.cx.update(|_, cx| voice.read(cx).transmitting()), live);
        h.wait_until("effective mute on the server", |cx| {
            cx.update(|_, cx| {
                c.read(cx)
                    .state
                    .my_voice()
                    .is_some_and(|v| v.state.mic_muted != live)
            })
        });
        h.accessible("Button", action);
    };
    let talking = "Unmute and stay live after key release";
    hold(&mut h, true, false, true, talking);
    hold(&mut h, true, true, false, "Unmute");
    hold(&mut h, true, false, true, talking);
    hold(&mut h, false, false, false, "Unmute");
    h.click("voice-mute");
    hold(
        &mut h,
        false,
        true,
        false,
        "Mute and stay muted after key release",
    );
    hold(&mut h, false, false, true, "Mute");
    hold(
        &mut h,
        false,
        true,
        false,
        "Mute and stay muted after key release",
    );
    h.click("voice-deafen");
    h.wait_until("deafened on the server", |cx| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .my_voice()
                .is_some_and(|v| v.state.sound_muted && v.state.mic_muted)
        })
    });
    h.click("voice-deafen");
    h.wait_until("undeafened with push-to-mute still held", |cx| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .my_voice()
                .is_some_and(|v| !v.state.sound_muted && v.state.mic_muted)
        })
    });
    assert!(!h.cx.update(|_, cx| voice.read(cx).transmitting()));
    hold(&mut h, false, false, true, "Mute");
    assert!(!my_state(&mut h).sharing_screen);
    // Push-to-talk and server echoes are silent.
    assert_eq!(
        cues.try_iter().collect::<Vec<_>>(),
        [Sound::Mute, Sound::Unmute, Sound::Deafen, Sound::Undeafen]
    );

    // A share reaches walt and shows as sharing; stopping and starting again
    // keeps the one published track, so walt never unsubscribes from it.
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };
    let sharing = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| voice.read(cx).read(|s| s.sharing.is_some()) == Some(true))
    };
    for round in 0..2 {
        if round == 0 {
            // The preview and the matching app are both local until confirmation.
            let sources = vec![
                Source {
                    source: ShareSource::Synthetic,
                    name: "Test pattern".into(),
                    owner: Some(17),
                },
                Source {
                    source: ShareSource::Window(0),
                    name: "Test pattern".into(),
                    owner: None,
                },
            ];
            let listing = || Sources {
                pictures: sources.clone(),
                apps: vec![(24, "Another app".into()), (17, "Music".into())],
            };
            h.cx.update(|window, cx| open_picker(voice.downgrade(), listing(), window, cx));
            click(h.cx, "share-source-0");
            h.wait_until("local preview", |cx| {
                cx.debug_bounds("share-preview").is_some()
            });
            h.accessible("Button", "Share audio: No audio");
            click(h.cx, "share-suggested");
            h.accessible("Button", "Share audio: App: Music");
            click(h.cx, "share-cancel");
            assert!(!sharing(h.cx));
            assert!(h.cx.update(|_, cx| voice.read(cx).share_name.is_none()));
            h.cx.update(|window, cx| open_picker(voice.downgrade(), listing(), window, cx));
            click(h.cx, "share-resolution");
            h.cx.simulate_keystrokes("down enter");
            h.accessible("Button", "Resolution: 720p");
            h.accessible("Button", "FPS: 60");
            click(h.cx, "share-fps");
            h.cx.simulate_keystrokes("down down down enter");
            h.accessible("Button", "FPS: 120");
            h.accessible("Button", "Share audio: No audio");
            click(h.cx, "share-audio");
            h.cx.simulate_keystrokes("down down down down enter");
            click(h.cx, "share-source-0");
            h.wait_until("preview before switching", |cx| {
                cx.debug_bounds("share-preview").is_some()
            });
            click(h.cx, "share-source-1");
            h.accessible("Button", "Share window");
            h.wait_until("closed window", |cx| {
                cx.debug_bounds("share-unavailable").is_some()
            });
            assert!(h.cx.debug_bounds("share-preview").is_none());
            click(h.cx, "share-source-0");
            h.wait_until("preview after switching", |cx| {
                cx.debug_bounds("share-preview").is_some()
            });
            h.accessible("Button", "Share test pattern");
            h.accessible("Button", "Share audio: App: Music");
            assert!(!sharing(h.cx), "selecting a source does not share it");
            // The other source, resolution, FPS, audio, Cancel, then Share.
            h.cx.simulate_keystrokes("tab tab tab tab tab tab");
            // Hold the worker before it can publish. A late source listing
            // must not show a private preview on the outgoing display.
            let changes =
                h.cx.update(|_, cx| voice.read(cx).session.as_ref().unwrap().subscribe());
            let stall = changes.borrow();
            h.press_enter();
            h.cx.update(|window, cx| open_picker(voice.downgrade(), listing(), window, cx));
            assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
            drop(stall);
            rt.block_on(walt.wait_received(
                me,
                TrackSource::ScreenshareAudio,
                WAIT,
                "the synthetic app tone",
                |r| r.peak > 1000,
            ))
            .unwrap();
        } else {
            h.cx.update(|window, cx| {
                open_picker(
                    voice.downgrade(),
                    Sources {
                        pictures: vec![Source {
                            source: ShareSource::Synthetic,
                            name: "Test pattern".into(),
                            owner: None,
                        }],
                        apps: vec![],
                    },
                    window,
                    cx,
                )
            });
            h.accessible("Button", "Share audio: No audio");
            h.accessible("Button", "Resolution: 720p");
            h.accessible("Button", "FPS: 120");
            click(h.cx, "share-source-0");
            h.wait_until("silent preview", |cx| {
                cx.debug_bounds("share-preview").is_some()
            });
            click(h.cx, "share-start");
        }
        let frame = rt
            .block_on(walt.wait_more_frames(me, TrackSource::Screenshare, 30, WAIT))
            .unwrap_or_else(|e| panic!("share round {round}: {e:#}"));
        assert_eq!((frame.width, frame.height), (1280, 720));
        h.cx.update(|_, cx| {
            assert_eq!(voice.read(cx).read(|s| s.sharing.unwrap().1.fps), Some(120));
        });
        if round == 1 {
            // Allow the first share's jitter buffer to drain, then sample
            // across fresh video frames from the silent restart.
            let audio = TrackSource::ScreenshareAudio;
            let before = walt.received(me, audio);
            rt.block_on(walt.wait_more_frames(me, TrackSource::Screenshare, 30, WAIT))
                .unwrap();
            assert_eq!(walt.received(me, audio).loud_since(&before), 0);
        }
        h.wait_until("sharing on the server", |cx| {
            cx.update(|_, cx| {
                c.read(cx)
                    .state
                    .my_voice()
                    .is_some_and(|v| v.state.sharing_screen)
            })
        });
        // The first share ends with Walt still watching. Rewatching a new
        // share on that same publication must cue the publisher again.
        let mut expected = vec![Sound::StreamStarted, Sound::ViewerJoined];
        if round == 1 {
            expected.push(Sound::ViewerLeft);
        }
        for publisher_id in [Some(me), Some(me), None].into_iter().take(expected.len()) {
            rt.block_on(walt_conn.request::<VoiceWatch>(VoiceWatchParams {
                publisher_id,
                source: VoiceSource::ScreenShare,
            }))
            .unwrap();
        }
        for expected in expected {
            h.wait_until("publisher cue", |_| match cues.try_recv() {
                Ok(sound) => {
                    assert_eq!(sound, expected);
                    true
                }
                Err(_) => false,
            });
        }
        if round == 0 {
            // The sender sees what is live and stops it from there.
            h.wait_until("the live banner", |cx| sharing(cx));
            click(h.cx, "stop-sharing");
        } else {
            h.cx.update(|_, cx| voice.update(cx, |v, cx| v.stop_sharing(cx)));
        }
        h.wait_until("not sharing on the server", |cx| {
            cx.update(|_, cx| {
                c.read(cx)
                    .state
                    .my_voice()
                    .is_some_and(|v| !v.state.sharing_screen)
            })
        });
        assert_eq!(cues.try_iter().collect::<Vec<_>>(), [Sound::StreamEnded]);
    }
    assert!(walt.received(me, TrackSource::Screenshare).live);
    let unsubscribed = format!("unsubscribed ({me}, 3)");
    assert!(
        !walt.log().contains(&unsubscribed),
        "the share stays one published track: {:?}",
        walt.log()
    );

    // Watching walt's share draws its frames on the stage.
    h.wait_until("walt sharing", |cx| {
        cx.update(|_, cx| {
            c.read(cx)
                .state
                .voice
                .get(&walt_id)
                .is_some_and(|s| s.state.sharing_screen)
        })
    });
    h.cx.update(|_, cx| {
        voice.update(cx, |v, cx| {
            v.watch(walt_id, TrackSource::Screenshare, true, cx)
        })
    });
    let stage = h.cx.update(|_, cx| voice.read(cx).watches[0].stage.clone());
    h.wait_until("walt's share on the stage", |cx| {
        cx.update(|_, cx| stage.read(cx).frame.is_some())
    });
    // The frame rate is a detail the viewer turns on.
    assert!(!h.cx.update(|_, cx| stage.read(cx).show_fps));
    click(h.cx, format!("stage-fps-screen-{walt_id}").leak());
    assert!(h.cx.update(|_, cx| stage.read(cx).show_fps));
    h.cx.update(|_, cx| {
        voice.update(cx, |v, cx| {
            v.watch(walt_id, TrackSource::Screenshare, false, cx)
        })
    });
    h.wait_until("the stage cleared", |cx| {
        cx.update(|_, cx| stage.read(cx).frame.is_none())
    });
    rt.block_on(watcher(&mut events, true));
    rt.block_on(watcher(&mut events, false));

    // Leaving frees the seat and cancels even a local-only preview.
    let sources = Sources {
        pictures: vec![Source {
            source: ShareSource::Synthetic,
            name: "Test pattern".into(),
            owner: None,
        }],
        apps: vec![],
    };
    h.cx.update(|window, cx| open_picker(voice.downgrade(), sources, window, cx));
    click(h.cx, "share-source-0");
    h.wait_until("local preview before leaving", |cx| {
        cx.debug_bounds("share-preview").is_some()
    });
    h.cx.update(|_, cx| voice.update(cx, |v, cx| drop(v.leave(cx))));
    h.wait_until("the desktop out of voice", |cx| {
        cx.update(|_, cx| c.read(cx).state.my_voice().is_none())
    });
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(h.cx.debug_bounds("share-preview").is_none());
    assert_eq!(cues.try_iter().collect::<Vec<_>>(), [Sound::Leave]);

    // Signing out and quitting free the seat too, rather than leaving a
    // ghost for the server's 60 s grace period. Another client watches.
    let observer = rt
        .block_on(Client::connect(auth.clone(), &mut tokens.clone()))
        .unwrap();
    let seated = |want: bool, what: &str| {
        let start = Instant::now();
        while observer.state().voice.contains_key(&me) != want {
            assert!(start.elapsed() < WAIT, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let join = |h: &mut Harness, voice: &Entity<ripcord_desktop::voice::Voice>| {
        h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(channel_id, window, cx)));
        h.wait_until("the desktop in voice", |cx| {
            cx.update(|_, cx| voice.read(cx).session.is_some())
        });
    };
    join(&mut h, &voice);
    seated(true, "the seat before signing out");
    h.cx.update(|_, cx| chat.update(cx, |chat, cx| chat.sign_out(cx)));
    seated(false, "the seat to go on sign-out");

    let mut h = open_app();
    h.sign_in_again(&vera);
    let chat = h.chat_view();
    let voice = h.cx.update(|_, cx| chat.read(cx).voice.clone());
    join(&mut h, &voice);
    seated(true, "the seat before quitting");
    // Quit through a clone: quitting frees the window's test context first.
    let app_cx: gpui::TestAppContext = h.cx.cx.clone();
    app_cx.quit();
    seated(false, "the seat to go on quit");
    rt.block_on(walt.close());
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_keys_need_a_fresh_press_after_interruption() {
    use ripcord_client::protocol::{
        ChannelPermission::{Join, Speak, ViewChannel, Webcam},
        methods::{
            ChannelOverrideSubject, CreateChannel, CreateChannelParams, SetChannelOverride,
            SetChannelOverrideParams, UpdateChannel, UpdateChannelParams,
        },
    };
    assert_eq!(std::env::var("RIPCORD_FAKE_AUDIO").as_deref(), Ok("1"));
    let rt = tokio();
    let host = OwnServer::fresh();
    let auth = Auth::new(&host.url());
    let tokens = rt
        .block_on(ripcord_e2e::setup::local(
            &auth,
            &host.data.0,
            "owner",
            &PASSWORD,
        ))
        .unwrap();
    let (owner, ready, _events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
    let (rtc, media) = tokio::sync::watch::channel(true);
    let (proxy, online) = rt.block_on(proxy_with_media(host.port, Some(media), None, None));
    let mut h = open_app();
    let (keys, input) = tokio::sync::watch::channel(Vec::new());
    h.cx.update(|_, cx| cx.set_global(ripcord_desktop::media::ptt::FakeKeys(input)));
    let (ctrl, f17, f18) = if cfg!(windows) {
        (0xA2, 0x80, 0x81)
    } else {
        (0x3B, 0x40, 0x4F)
    };
    // Pump GPUI across several polls and the release delay, including
    // transitions that should leave the mic closed and produce no event.
    let press = |h: &mut Harness, down: &[u16]| {
        keys.send_replace(down.to_vec());
        let start = Instant::now();
        h.wait_until("keyboard poll", |_| {
            start.elapsed() >= Duration::from_millis(100)
        });
    };
    h.sign_in_at(&proxy, &unique("speaker"));
    let chat = h.chat_view();
    let (voice, client) = h.cx.update(|_, cx| {
        let c = chat.read(cx);
        (c.voice.clone(), c.client.clone())
    });
    let channel_id = rt
        .block_on(owner.request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Voice,
            name: unique("keys"),
            category_id: ready.categories[0].id,
        }))
        .unwrap()
        .id;
    let permissions = |permissions| {
        rt.block_on(
            owner.request::<SetChannelOverride>(SetChannelOverrideParams {
                subject: ChannelOverrideSubject {
                    channel_id,
                    user_id: Some(client.state().me.id),
                    role_id: None,
                },
                permissions,
            }),
        )
        .unwrap();
    };
    permissions(vec![ViewChannel, Join, Speak, Webcam]);
    rt.block_on(owner.request::<UpdateChannel>(UpdateChannelParams {
        channel_id,
        private: Some(true),
        ..Default::default()
    }))
    .unwrap();
    h.cx.update(|w, cx| {
        voice.update(cx, |v, cx| {
            v.set_muted(true, cx);
            v.join(channel_id, w, cx);
        })
    });
    let allowed = |h: &mut Harness, expected| {
        h.wait_until("microphone permission", |cx| {
            cx.update(|_, cx| voice.read(cx).read(|s| s.allowed.mic) == Some(expected))
        });
    };
    let talk = |h: &mut Harness| {
        h.cx.update(|_, cx| {
            voice.update(cx, |v, cx| {
                v.set_push_held(
                    Held {
                        talk: true,
                        mute: false,
                    },
                    cx,
                );
            })
        })
    };
    let live = |h: &mut Harness, expected| {
        h.wait_until("temporary override and seat agree", |cx| {
            cx.update(|_, cx| voice.read(cx).transmitting() == expected && voice.read(cx).mic_muted)
                && client
                    .state()
                    .my_voice()
                    .is_some_and(|s| s.state.mic_muted != expected)
        });
    };
    allowed(&mut h, true);
    talk(&mut h);
    live(&mut h, true);
    h.cx.update(|_, cx| {
        voice.update(cx, |v, cx| {
            let mut prefs = v.prefs.clone();
            prefs.push_to_talk = Some("Ctrl+F17".into());
            prefs.push_to_mute = Some("F18".into());
            v.set_prefs(prefs, cx);
        })
    });
    live(&mut h, false);
    if ripcord_desktop::media::ptt::SUPPORTED {
        h.cx.update(|w, cx| chat.update(cx, |c, cx| c.open_settings(w, cx)));
        h.click("page-Voice & video");
        h.wait_until("shortcut editor", |cx| {
            cx.debug_bounds("record-talk").is_some()
        });
        h.click("record-talk");
        // A global press already queued when the recorder opened must be ignored.
        talk(&mut h);
        assert!(!h.cx.update(|_, cx| voice.read(cx).transmitting()));
        h.cx.simulate_keystrokes("ctrl-f17");
        live(&mut h, false);
        // Starting a recording must also preserve an existing temporary mute.
        h.cx.update(|_, cx| {
            voice.update(cx, |v, cx| {
                v.set_push_held(
                    Held {
                        talk: false,
                        mute: true,
                    },
                    cx,
                );
                v.set_muted(false, cx);
            })
        });
        h.click("record-mute");
        assert!(!h.cx.update(|_, cx| voice.read(cx).transmitting()));
        h.cx.update(|_, cx| voice.update(cx, |v, cx| v.set_muted(true, cx)));
        h.click("cancel-voice-keys");
        h.cx.simulate_keystrokes("escape");
        h.wait_until("back in voice", |cx| {
            cx.update(|_, cx| chat.read(cx).settings.is_none())
        });
    }
    talk(&mut h);
    live(&mut h, true);
    h.click("voice-deafen");
    talk(&mut h);
    h.click("voice-deafen");
    live(&mut h, false);
    talk(&mut h);
    live(&mut h, true);
    permissions(vec![ViewChannel, Join, Webcam]);
    allowed(&mut h, false);
    talk(&mut h);
    permissions(vec![ViewChannel, Join, Speak, Webcam]);
    allowed(&mut h, true);
    live(&mut h, false);
    press(&mut h, &[]);
    press(&mut h, &[ctrl, f17]);
    live(&mut h, true);
    let (peer, _) = rt
        .block_on(Peer::join(
            &owner,
            &host.url(),
            channel_id,
            Media::default(),
        ))
        .unwrap();
    let speaker = client.state().me.id;
    let mic = || peer.received(speaker, TrackSource::Microphone);
    let audible = |h: &mut Harness| {
        let start = mic();
        h.wait_until("fresh microphone at the peer", |_| {
            mic().loud_since(&start) > 30
        });
    };
    audible(&mut h);
    let generation = client.generation();
    online.send_replace(false);
    h.wait_until("talk override stopped offline", |cx| {
        client.status() != Status::Connected && cx.update(|_, cx| !voice.read(cx).transmitting())
    });
    // Only Ripcord is offline. An old or new talk press must not open a
    // muted microphone, but push-to-mute must still close an open one.
    press(&mut h, &[]);
    press(&mut h, &[ctrl, f17]);
    assert!(!h.cx.update(|_, cx| voice.read(cx).transmitting()));
    press(&mut h, &[]);
    h.cx.update(|_, cx| voice.update(cx, |v, cx| v.set_muted(false, cx)));
    audible(&mut h);
    press(&mut h, &[f18]);
    std::thread::sleep(Duration::from_millis(500));
    let before = mic();
    std::thread::sleep(Duration::from_secs(1));
    let loud = mic().loud_since(&before);
    eprintln!("Offline push-to-mute: {loud} loud mic chunks per second");
    assert_eq!(loud, 0);
    assert!(!h.cx.update(|_, cx| voice.read(cx).transmitting()));
    press(&mut h, &[]);
    audible(&mut h);
    // A second press stays down through the restore, even when talk is
    // pressed alongside it. Losing the mute latch would open the mic.
    press(&mut h, &[f18, ctrl, f17]);
    assert!(!h.cx.update(|_, cx| voice.read(cx).transmitting()));
    std::thread::sleep(Duration::from_millis(500));
    let restoring = mic();
    online.send_replace(true);
    h.wait_until("restored seat", |cx| {
        client.generation() != generation
            && client.state().my_voice().is_some()
            && cx.update(|_, cx| !voice.read(cx).joining)
    });
    assert!(!h.cx.update(|_, cx| voice.read(cx).transmitting()));
    assert_eq!(mic().loud_since(&restoring), 0, "mute held through restore");
    h.cx.update(|_, cx| voice.update(cx, |v, cx| v.set_muted(true, cx)));
    // F18 changes force the watcher to resend both keys. The talk press
    // started offline and must stay disarmed until F17 actually goes up.
    let restored = mic();
    press(&mut h, &[ctrl, f17]);
    press(&mut h, &[ctrl, f17, f18]);
    press(&mut h, &[ctrl, f17]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(mic().loud_since(&restored), 0, "no stale talk on restore");
    live(&mut h, false);
    press(&mut h, &[ctrl]);
    press(&mut h, &[ctrl, f17]);
    live(&mut h, true);
    audible(&mut h);

    // Lose only LiveKit signalling, so the SDK misses the token refresh
    // when the owner revokes camera access. Ripcord still holds our seat.
    h.cx.update(|_, cx| {
        voice.update(cx, |v, cx| {
            v.prefs.camera = Some("ripcord:synthetic".into());
            v.set_camera(true, cx);
        })
    });
    let camera = || peer.received(speaker, TrackSource::Camera);
    h.wait_until("published camera", |_| camera().frames > 10);
    let generation = client.generation();
    rtc.send_replace(false);
    live(&mut h, false);
    permissions(vec![ViewChannel, Join, Speak]);
    rtc.send_replace(true);
    h.wait_until("media recovered without camera access", |cx| {
        assert_eq!(client.generation(), generation);
        cx.update(|_, cx| {
            let v = voice.read(cx);
            assert_eq!(
                v.channel_id,
                Some(channel_id),
                "lost an active Ripcord seat"
            );
            !v.joining
                && v.read(|s| !s.allowed.camera && s.camera.is_none() && s.preview().is_none())
                    == Some(true)
        })
    });
    live(&mut h, false);
    let silent = mic();
    let stopped = camera();
    press(&mut h, &[ctrl, f17, f18]);
    press(&mut h, &[ctrl, f17]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        mic().loud_since(&silent),
        0,
        "old talk after media recovery"
    );
    assert_eq!(camera().frames_since(&stopped), 0);
    press(&mut h, &[ctrl]);
    press(&mut h, &[ctrl, f17]);
    live(&mut h, true);
    audible(&mut h);

    // Losing the seat itself during a second outage must end the call.
    rtc.send_replace(false);
    live(&mut h, false);
    permissions(vec![ViewChannel]);
    rtc.send_replace(true);
    h.wait_until("removed from voice", |cx| {
        client.state().my_voice().is_none()
            && cx.update(|_, cx| voice.read(cx).channel_id.is_none())
    });
    rt.block_on(peer.close());
    rt.block_on(owner.request::<DeleteChannel>(ChannelIdParams { channel_id }))
        .unwrap();
}

/// Cut only the desktop's WebSocket and LiveKit signalling. The other peer
/// stays on the server directly; no host network settings change.
async fn signalling_proxy(port: u16) -> (String, tokio::sync::watch::Sender<bool>) {
    proxy_with_media(port, None, None, None).await
}

async fn proxy_with_media(
    port: u16,
    media: Option<tokio::sync::watch::Receiver<bool>>,
    disconnect: Option<livekit::DisconnectReason>,
    delay: Option<Arc<tokio::sync::Barrier>>,
) -> (String, tokio::sync::watch::Sender<bool>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", proxy.local_addr().unwrap());
    let (online, status) = tokio::sync::watch::channel(true);
    let media = media.unwrap_or_else(|| status.clone());
    tokio::spawn(async move {
        while let Ok((mut client, _)) = proxy.accept().await {
            let mut connection = status.clone();
            let media = media.clone();
            let delay = delay.clone();
            tokio::spawn(async move {
                let mut prefix = [0; 8];
                if client.read_exact(&mut prefix).await.is_err() {
                    return;
                }
                let rtc = &prefix == b"GET /rtc";
                if rtc {
                    connection = media;
                }
                if !*connection.borrow_and_update() {
                    return;
                }
                if let Ok(mut server) = TcpStream::connect(("127.0.0.1", port)).await {
                    if server.write_all(&prefix).await.is_err() {
                        return;
                    }
                    tokio::select! {
                        _ = connection.changed() => {
                            if rtc && let Some(reason) = disconnect {
                                if let Some(delay) = delay {
                                    delay.wait().await; // stopped forwarding the old room
                                    delay.wait().await; // deliver its delayed end event
                                }
                                // Binary WebSocket frame: SignalResponse.leave (field 8),
                                // LeaveRequest.reason (field 2), action defaults to disconnect.
                                let leave = [0x82, 4, 0x42, 2, 0x10, reason as u8];
                                client.write_all(&leave).await.unwrap();
                                // Don't forward a second, competing reason from the server.
                                tokio::io::copy(&mut client, &mut tokio::io::sink()).await.ok();
                            }
                        },
                        _ = tokio::io::copy_bidirectional(&mut server, &mut client) => (),
                    }
                }
            });
        }
    });
    (url, online)
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn an_owner_resets_a_password_with_fresh_proof() {
    let host = OwnServer::with_owner("private-login");
    let mut owner = open_app();
    owner.enter(&host.url(), "private-login", false);
    let chat = owner.chat_view();
    let client = owner.cx.update(|_, cx| chat.read(cx).client.clone());
    let rt = tokio();
    let public = rt
        .block_on(client.request::<UpdateProfile>(UpdateProfileParams {
            name: Some("Community Lead".into()),
            ..Default::default()
        }))
        .unwrap();
    let setup = rt
        .block_on(client.request::<TotpSetup>(PasswordParams {
            password: PASSWORD.clone(),
        }))
        .unwrap();
    rt.block_on(client.request_renewing::<TotpConfirm>(TotpConfirmParams {
        setup_token: setup.setup_token,
        code: totp_code(&setup.secret, 0),
    }))
    .unwrap();

    let mut member = open_app();
    member.sign_in_at(&host.url(), "member");
    let target = member.chat_view();
    let id = member.cx.update(|_, cx| target.read(cx).state.me.id);
    let old = member.store().restore().unwrap().unwrap().1;
    owner.wait_until("the new member", |cx| {
        cx.update(|_, cx| chat.read(cx).state.members.contains_key(&id))
    });
    owner
        .cx
        .update(|w, cx| chat.update(cx, |c, cx| c.open_management(id, w, cx)));
    owner.click("owner-actions");
    owner.click("temporary-password");
    owner.cx.simulate_input("temporary-password-1");
    owner.click("moderate-reset-password");
    owner.cx.simulate_input(&PASSWORD);
    owner.press_enter();
    assert!(owner.cx.debug_bounds("confirm-moderation").is_some());
    owner.cx.simulate_keystrokes("tab");
    owner.cx.simulate_input(&setup.recovery_codes[0]);
    owner.click("confirm-moderation");

    member.connect_view();
    assert!(matches!(
        rt.block_on(Auth::new(&host.url()).refresh(&old.refresh_token)),
        Err(ripcord_client::Error::Api(body)) if body.code == ErrorCode::Unauthorized
    ));
    let login = member.credentials(&host.url(), "member", false);
    member.type_into(|v| &v.password, &login, "temporary-password-1");
    member.submit(&login);
    member.chat_view();
    member.cx.simulate_accessibility_activation();
    member.accessible("Label", "Replace your temporary password to continue.");
    member.accessible(
        "Label",
        &format!(
            "Owner Community Lead (#{}) reset your password at ",
            public.id
        ),
    );
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn an_owner_manages_a_member_with_named_confirmations() {
    let host = OwnServer::start();
    let mut h = open_app();
    h.enter(&host.url(), "owner", false);
    let chat = h.chat_view();
    let rt = tokio();
    let bob_tokens = register(&Auth::new(&host.url()), &rt, &unique("bob"));
    let bob = rt
        .block_on(Client::connect(
            Auth::new(&host.url()),
            &mut bob_tokens.clone(),
        ))
        .unwrap()
        .state()
        .me
        .id;
    let member = |h: &mut Harness| {
        h.cx.update(|_, cx| chat.read(cx).state.members.get(&bob).cloned())
    };
    h.wait_until("bob", |cx| {
        cx.update(|_, cx| chat.read(cx).state.members.contains_key(&bob))
    });
    h.cx.update(|w, cx| chat.update(cx, |c, cx| c.open_management(bob, w, cx)));
    h.cx.run_until_parked();
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };

    // A role change applies as soon as it is clicked, both ways.
    let role = member(&mut h).unwrap().role_ids[0];
    let selector: &'static str = format!("member-role-{role}").leak();
    for has in [false, true] {
        click(h.cx, selector);
        h.wait_until("the role change", |cx| {
            cx.update(|_, cx| chat.read(cx).state.members[&bob].role_ids.contains(&role) == has)
        });
    }

    // Owner actions wait behind Account access.
    assert!(h.cx.debug_bounds("moderate-delete").is_none());
    click(h.cx, "owner-actions");
    assert!(h.cx.debug_bounds("moderate-delete").is_some());

    // Ban asks first, by name; dismissing it leaves bob alone.
    click(h.cx, "moderate-ban");
    assert!(h.cx.debug_bounds("confirm-moderation").is_some());
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("confirm-moderation").is_none());
    assert!(!member(&mut h).unwrap().banned);
    click(h.cx, "moderate-ban");
    click(h.cx, "confirm-moderation");
    h.wait_until("bob banned", |cx| {
        cx.update(|_, cx| chat.read(cx).state.members[&bob].banned)
    });
    // Unban needs no confirmation.
    click(h.cx, "moderate-unban");
    h.wait_until("bob unbanned", |cx| {
        cx.update(|_, cx| !chat.read(cx).state.members[&bob].banned)
    });

    // Delete asks first too, then removes him.
    click(h.cx, "moderate-delete");
    click(h.cx, "confirm-moderation");
    h.wait_until("bob deleted", |cx| {
        cx.update(|_, cx| !chat.read(cx).state.members.contains_key(&bob))
    });
}

fn restores(server: &OwnServer) -> usize {
    voice_requests(server, "voice.restoreOrJoin")
}

fn failed_replacements(server: &OwnServer) -> usize {
    std::fs::read_to_string(server.data.0.join("server.log"))
        .unwrap()
        .lines()
        .filter(|line| {
            line.contains(r#""operation":"voice.restoreOrJoin""#)
                && line.contains(r#""stage":"media_connect""#)
                && line.contains(r#""reason":"connection_failed""#)
        })
        .count()
}

fn voice_requests(server: &OwnServer, operation: &str) -> usize {
    let operation = format!(r#""operation":"{operation}""#);
    std::fs::read_to_string(server.data.0.join("server.log"))
        .unwrap()
        .lines()
        .filter(|line| line.contains(&operation) && line.contains(r#""source":"server""#))
        .count()
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_restores_the_seat_if_ripcord_reconnects_before_handling_join() {
    let server = OwnServer::start();
    let rt = tokio();
    let (url, online) = rt.block_on(signalling_proxy(server.port));
    let (mut h, room, voice, client) = voice_viewer(&url);
    let generation = client.generation();
    h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(room, window, cx)));
    // Let the network complete the join and reconnect without pumping GPUI.
    let mut changes = client.subscribe();
    rt.block_on(async {
        tokio::time::timeout(WAIT, async {
            while client.state().my_voice().is_none() {
                changes.changed().await.unwrap();
            }
            online.send_replace(true);
            while client.generation() == generation {
                changes.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
    });
    h.wait_until("joined on the new connection", |cx| {
        cx.update(|_, cx| {
            let v = voice.read(cx);
            assert_eq!(v.channel_id, Some(room));
            !v.joining && v.session.is_some()
        })
    });
    assert_eq!(restores(&server), 1);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_releases_a_new_seat_when_the_old_room_reports_removal() {
    use livekit::DisconnectReason::{DuplicateIdentity, ParticipantRemoved};
    use ripcord_client::protocol::{Empty, voice::VoiceLeave};

    for (reason, rejoin) in [
        (ParticipantRemoved, false),
        (ParticipantRemoved, true),
        (DuplicateIdentity, true),
    ] {
        let server = OwnServer::start();
        let rt = tokio();
        let (rtc, media) = tokio::sync::watch::channel(true);
        let delay = Arc::new(tokio::sync::Barrier::new(2));
        let (url, online) = rt.block_on(proxy_with_media(
            server.port,
            Some(media),
            Some(reason),
            Some(delay.clone()),
        ));
        let (mut h, room, voice, client) = voice_viewer(&url);
        h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(room, window, cx)));
        h.wait_until("desktop joined", |cx| {
            cx.update(|_, cx| voice.read(cx).session.is_some())
        });
        let generation = client.generation();
        let mut changes = client.subscribe();
        // Simulate grace expiry without waiting a minute. Keep the old room's
        // removal in transit until the reconnect has acquired a fresh seat.
        rt.block_on(async {
            tokio::time::timeout(WAIT, async {
                rtc.send_replace(true);
                delay.wait().await;
                client.request::<VoiceLeave>(Empty {}).await.unwrap();
                online.send_replace(true);
                while client.generation() == generation {
                    changes.changed().await.unwrap();
                }
                assert!(client.state().my_voice().is_none());
                h.cx.update(|window, cx| voice.update(cx, |v, cx| v.reconnected(window, cx)));
                // Don't pump GPUI until both the new seat and the terminal event exist.
                while client.state().my_voice().is_none() {
                    changes.changed().await.unwrap();
                }
                delay.wait().await;
                while h.cx.update(|_, cx| voice.read(cx).read(|s| s.ended)) != Some(Some(reason)) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        });
        h.wait_until("call ended locally", |cx| {
            cx.update(|_, cx| voice.read(cx).channel_id.is_none())
        });
        assert_eq!(restores(&server), 1);
        if rejoin {
            h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(room, window, cx)));
            h.wait_until("new call in the same room", |cx| {
                cx.update(|_, cx| voice.read(cx).session.is_some())
            });
            assert!(client.state().my_voice().is_some());
        } else {
            h.wait_until("fresh seat released after removal", |_| {
                client.state().my_voice().is_none()
            });
        }
        // One leave simulates expiry. Only a removal warrants a second.
        assert_eq!(
            voice_requests(&server, "voice.leave"),
            1 + usize::from(reason == ParticipantRemoved)
        );
    }
}

// Advance only GPUI's backoff clock. The grant requests, failed LiveKit
// connections and diagnostics still run on the network runtime.
fn wait_for_replacement_retry(h: &mut Harness, server: &OwnServer) {
    h.wait_until("backoff after a failed retry", |cx| {
        if failed_replacements(server) >= 2 {
            return true;
        }
        cx.executor().advance_clock(Duration::from_millis(50));
        false
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_recovers_a_timeout_and_leaves_after_exhausting_replacement_retries() {
    let server = OwnServer::start();
    let rt = tokio();
    let (rtc, media) = tokio::sync::watch::channel(true);
    let (url, _online) = rt.block_on(proxy_with_media(
        server.port,
        Some(media),
        Some(livekit::DisconnectReason::ConnectionTimeout),
        None,
    ));
    let (mut h, room, voice, client) = voice_viewer(&url);
    h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(room, window, cx)));
    h.wait_until("desktop joined", |cx| {
        cx.update(|_, cx| voice.read(cx).session.is_some())
    });
    let generation = client.generation();
    rtc.send_replace(true);
    h.wait_until("replacement connected", |cx| {
        cx.update(|_, cx| {
            let v = voice.read(cx);
            assert_eq!(v.channel_id, Some(room));
            restores(&server) > 0 && !v.joining && v.read(|s| s.ended.is_none()) == Some(true)
        })
    });
    assert_eq!(restores(&server), 1);
    rtc.send_replace(false);
    h.wait_until("first failed replacement", |_| {
        failed_replacements(&server) > 0
    });
    let clock = h.cx.executor();
    let start = clock.now();
    wait_for_replacement_retry(&mut h, &server);
    clock.advance_clock(start + Duration::from_secs(44) - clock.now());
    h.wait_until("another failed replacement", |_| {
        failed_replacements(&server) >= 3
    });
    assert!(client.state().my_voice().is_some());
    assert!(h.cx.update(|_, cx| voice.read(cx).joining));
    clock.advance_clock(Duration::from_secs(1));
    h.wait_until("seat released at 45 seconds", |cx| {
        client.state().my_voice().is_none()
            && cx.update(|_, cx| voice.read(cx).channel_id.is_none())
    });
    assert!(restores(&server) > 2);
    assert_eq!(voice_requests(&server, "voice.leave"), 1);
    assert_eq!(client.generation(), generation);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_retries_cannot_undo_leave_removal_or_transfer() {
    use ripcord_client::protocol::{Empty, voice::VoiceLeave};
    enum End {
        Leave,
        Removed,
        Transferred,
    }

    for end in [End::Leave, End::Removed, End::Transferred] {
        let server = OwnServer::start();
        let rt = tokio();
        let (rtc, media) = tokio::sync::watch::channel(true);
        let (url, _online) = rt.block_on(proxy_with_media(
            server.port,
            Some(media),
            Some(livekit::DisconnectReason::ConnectionTimeout),
            None,
        ));
        let (mut h, room, voice, client) = voice_viewer(&url);
        h.cx.update(|w, cx| voice.update(cx, |v, cx| v.join(room, w, cx)));
        h.wait_until("desktop joined", |cx| {
            cx.update(|_, cx| voice.read(cx).session.is_some())
        });
        let auth = Auth::new(&server.url());
        let observer = register(&auth, &rt, "observer");
        let (conn, _, _events) = rt.block_on(auth.connect(&observer.token)).unwrap();
        let (peer, _) = rt
            .block_on(Peer::join(&conn, &server.url(), room, Media::default()))
            .unwrap();
        let me = client.state().me.id;
        let mic = || peer.received(me, TrackSource::Microphone);
        h.wait_until("original mic", |_| mic().loud > 30);
        let original = mic().sid;
        rtc.send_replace(false);
        wait_for_replacement_retry(&mut h, &server);
        let attempts = restores(&server);
        assert!(attempts >= 2 && client.state().my_voice().is_some());
        assert!(h.cx.update(|_, cx| voice.read(cx).joining));
        assert_eq!(voice_requests(&server, "voice.leave"), 0);
        let other = match end {
            End::Leave => {
                h.cx.update(|_, cx| voice.update(cx, |v, cx| drop(v.leave(cx))));
                None
            }
            End::Removed => {
                // Remove the seat behind the UI, with no permission block
                // to prevent an erroneous restore from taking it right back.
                rt.block_on(client.request::<VoiceLeave>(Empty {})).unwrap();
                // The reply can arrive before the client applies VoiceLeft.
                h.wait_until("removal received during backoff", |_| {
                    client.state().my_voice().is_none()
                });
                None
            }
            End::Transferred => {
                let tokens = register(&auth, &rt, "viewer");
                let (device, _, events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
                let (replacement, _) = rt
                    .block_on(Peer::join(
                        &device,
                        &server.url(),
                        room,
                        Media {
                            mic: Some(770.0),
                            ..Default::default()
                        },
                    ))
                    .unwrap();
                h.wait_until("second device mic", |_| {
                    let now = mic();
                    now.live && now.sid != original && now.loud > 30
                });
                Some((replacement, device, events))
            }
        };
        let before = mic();
        let history = peer.log().len();
        rtc.send_replace(true);
        h.cx.executor().advance_clock(Duration::from_secs(3));
        // Observe real media after the retry would have fired.
        let start = Instant::now();
        h.wait_until("past the next retry", |_| {
            start.elapsed() >= Duration::from_secs(3)
        });
        assert!(h.cx.update(|_, cx| voice.read(cx).channel_id.is_none()));
        assert_eq!(client.state().my_voice().is_some(), other.is_some());
        assert!(
            !peer.log()[history..]
                .iter()
                .any(|e| e.starts_with("remote published"))
        );
        if let Some((replacement, _device, _events)) = other {
            assert_eq!(voice_requests(&server, "voice.leave"), 0);
            assert_eq!(mic().sid, before.sid);
            assert!(mic().live && mic().loud_since(&before) > 100);
            rt.block_on(replacement.close());
        } else {
            assert_eq!(restores(&server), attempts);
            assert_eq!(voice_requests(&server, "voice.leave"), 1);
        }
        rt.block_on(peer.close());
    }
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_waits_for_signalling_after_timeout_but_not_after_removal_or_move() {
    use livekit::DisconnectReason::{ConnectionTimeout, DuplicateIdentity, ParticipantRemoved};
    for reason in [ConnectionTimeout, DuplicateIdentity, ParticipantRemoved] {
        let server = OwnServer::start();
        let rt = tokio();
        let (rtc, media) = tokio::sync::watch::channel(true);
        let (url, online) = rt.block_on(proxy_with_media(
            server.port,
            Some(media),
            Some(reason),
            None,
        ));
        let (mut h, room, voice, client) = voice_viewer(&url);
        h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(room, window, cx)));
        h.wait_until("desktop joined", |cx| {
            cx.update(|_, cx| voice.read(cx).session.is_some())
        });
        online.send_replace(false);
        h.wait_until("Ripcord offline", |_| {
            client.status() == Status::Reconnecting
        });
        assert!(client.state().my_voice().is_some());
        rtc.send_replace(true);
        if reason != ConnectionTimeout {
            h.wait_until("call ended while offline", |cx| {
                cx.update(|_, cx| voice.read(cx).channel_id.is_none())
            });
            assert_eq!(restores(&server), 0);
        } else {
            h.wait_until("waiting for Ripcord", |cx| {
                cx.update(|_, cx| {
                    let v = voice.read(cx);
                    !v.joining && v.read(|s| s.ended) == Some(Some(reason))
                })
            });
            online.send_replace(true);
            h.wait_until("recovered after reconnect", |cx| {
                cx.update(|_, cx| {
                    let v = voice.read(cx);
                    !v.joining && v.read(|s| s.ended) == Some(None)
                })
            });
            assert_eq!(restores(&server), 1);
        }
    }
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_recovers_after_signalling_loss_and_server_restart() {
    recovery_call(Outage::Restart);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_recovers_when_chat_restarts_before_media() {
    recovery_call(Outage::MediaLate);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_recovers_after_seat_expiry() {
    recovery_call(Outage::SeatExpired);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn voice_requires_new_capture_after_two_minutes_offline() {
    recovery_call(Outage::CaptureExpired);
}

#[derive(PartialEq)]
enum Outage {
    Restart,
    MediaLate,
    SeatExpired,
    CaptureExpired,
}

fn recovery_call(outage: Outage) {
    use livekit::DisconnectReason::{ConnectionTimeout, UnknownReason};
    use ripcord_client::protocol::{Empty, voice::VoiceLeave};

    assert_eq!(std::env::var("RIPCORD_FAKE_AUDIO").as_deref(), Ok("1"));
    let mut server = OwnServer::start();
    let rt = tokio();
    let (rtc, media) = tokio::sync::watch::channel(true);
    // Exhausting the SDK's retries after signalling EOF preserves UnknownReason.
    let disconnect = match outage {
        Outage::SeatExpired => Some(UnknownReason),
        Outage::CaptureExpired => Some(ConnectionTimeout),
        _ => None,
    };
    let (url, online) = rt.block_on(proxy_with_media(server.port, Some(media), disconnect, None));
    let mut h = open_app();
    h.sign_in_at(&url, &unique("vera"));
    let chat = h.chat_view();
    let (voice, client, me, channel) = h.cx.update(|_, cx| {
        let chat = chat.read(cx);
        let channel = chat
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .unwrap();
        (
            chat.voice.clone(),
            chat.client.clone(),
            chat.state.me.id,
            channel.id,
        )
    });
    h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(channel, window, cx)));
    h.wait_until("desktop joined", |cx| {
        cx.update(|_, cx| voice.read(cx).session.is_some())
    });
    let direct = server.url();
    let auth = Auth::new(&direct);
    let tokens = register(&auth, &rt, &unique("walt"));
    let peer = || {
        let (conn, _, events) = rt.block_on(auth.connect(&tokens.token)).unwrap();
        let (peer, _) = rt
            .block_on(Peer::join(
                &conn,
                &direct,
                channel,
                Media {
                    mic: Some(330.0),
                    screen: Some((320, 180)),
                    ..Default::default()
                },
            ))
            .unwrap();
        (peer, conn, events)
    };
    let (walt, conn, mut events) = peer();
    h.wait_until("remote share listed", |cx| {
        cx.update(|_, cx| {
            voice
                .read(cx)
                .video_of(walt.user_id, TrackSource::Screenshare)
                .is_some()
        })
    });
    h.cx.update(|_, cx| {
        voice.update(cx, |v, cx| {
            v.prefs.share_preset = ripcord_desktop::media::Preset {
                name: "180p30",
                width: 320,
                height: 180,
                fps: 30,
            };
            v.share(ShareSource::Synthetic, ShareSound::System, cx);
            v.prefs.camera = Some("ripcord:synthetic".into());
            v.set_camera(true, cx);
            v.watch(walt.user_id, TrackSource::Screenshare, true, cx);
        })
    });
    let check = |h: &mut Harness, peer: &Peer| {
        h.wait_until("both video flags on the server", |cx| {
            cx.update(|_, cx| {
                chat.read(cx)
                    .state
                    .my_voice()
                    .is_some_and(|s| s.state.sharing_screen && s.state.webcam_enabled)
            })
        });
        for (source, size) in [
            (TrackSource::Camera, (1280, 720)),
            (TrackSource::Screenshare, (320, 180)),
        ] {
            // The first frames after reconnect can still be downscaled.
            let before = peer.received(me, source);
            rt.block_on(
                peer.wait_received(me, source, WAIT, "fresh full-size video", |r| {
                    r.live && r.frames_since(&before) >= 12 && (r.width, r.height) == size
                }),
            )
            .unwrap();
        }
        for source in [TrackSource::ScreenshareAudio, TrackSource::Microphone] {
            let before = peer.received(me, source);
            rt.block_on(
                peer.wait_received(me, source, WAIT, "fresh loud audio", |r| {
                    r.live && r.loud_since(&before) >= 12
                }),
            )
            .unwrap();
        }
        let before = h.cx.update(|_, cx| {
            voice
                .read(cx)
                .session
                .as_ref()
                .unwrap()
                .fake_playback()
                .loud
        });
        h.wait_until("fresh incoming audio", |cx| {
            cx.update(|_, cx| {
                voice
                    .read(cx)
                    .session
                    .as_ref()
                    .unwrap()
                    .fake_playback()
                    .loud
                    > before + 40
            })
        });
        grid_frames(h, &voice, &[(peer.user_id, TrackSource::Screenshare, 320)]);
        h.wait_until("both local previews alongside the watched share", |cx| {
            cx.debug_bounds("camera-preview").is_some()
                && cx.debug_bounds("screen-preview").is_some()
                && cx.debug_bounds("watched-video").is_some()
        });
    };
    check(&mut h, &walt);
    // A changed preference must never redirect the active camera during
    // recovery. Only the original capture is still valid.
    h.cx.update(|_, cx| voice.update(cx, |v, _| v.prefs.camera = Some("\0".into())));
    // Repeated disconnects within 30 s retain the client's backoff, up
    // to 30 s plus jitter. Keep the media deadlines separate and short.
    let reconnect = |h: &mut Harness, generation| {
        let start = Instant::now();
        while client.generation() == generation {
            h.cx.run_until_parked();
            assert!(
                start.elapsed() < Duration::from_secs(40),
                "no new connection"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let restored = |h: &mut Harness| {
        h.wait_until("seat restored", |cx| {
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.update(|_, cx| {
                let v = voice.read(cx);
                assert_eq!(
                    v.channel_id,
                    Some(channel),
                    "automatic recovery lost the call"
                );
                !v.joining && client.state().my_voice().is_some()
            })
        });
    };
    let generation = client.generation();
    let before = walt.log().len();
    let original = [
        TrackSource::Microphone,
        TrackSource::Camera,
        TrackSource::Screenshare,
        TrackSource::ScreenshareAudio,
    ]
    .map(|source| (source, walt.received(me, source).sid.unwrap()));
    online.send_replace(false);
    h.wait_until("desktop disconnected", |_| {
        client.status() == Status::Reconnecting
    });
    if let Some(reason) = disconnect {
        // End the old room before removing its seat, as in a long outage.
        // A second connection can release a grace seat but not an open one.
        rtc.send_replace(false);
        h.wait_until("media disconnected and seat in grace", |cx| {
            cx.update(|_, cx| {
                let v = voice.read(cx);
                assert_eq!(v.channel_id, Some(channel), "{reason:?} ended the call");
                v.read(|s| s.ended) == Some(Some(reason))
            }) && std::fs::read_to_string(server.data.0.join("server.log"))
                .unwrap()
                .contains("voice seat waiting for a reconnect")
        });
        rt.block_on(async {
            let (device, _, _events) = auth.connect(&client.tokens().token).await.unwrap();
            device.request::<VoiceLeave>(Empty {}).await.unwrap();
            tokio::time::timeout(WAIT, async {
                loop {
                    if let Event::VoiceLeft(left) = events.next().await.unwrap().event
                        && left.user_id == me
                    {
                        break;
                    }
                }
            })
            .await
            .expect("the peer never saw the old seat disappear");
        });
        #[cfg(debug_assertions)]
        {
            let age = |h: &mut Harness, seconds| {
                h.cx.update(|_, cx| {
                    voice
                        .read(cx)
                        .read(|s| s.age_captures_for_test(Duration::from_secs(seconds)))
                        .unwrap();
                });
            };
            age(&mut h, 65);
            if outage == Outage::CaptureExpired {
                // Neither gap alone expires capture. A worker that mistakenly
                // renews while offline would resume both sources on recovery.
                let aged = Instant::now();
                h.wait_until("offline worker checked capture", |cx| {
                    cx.update(|_, cx| {
                        voice
                            .read(cx)
                            .read(|s| s.capture_tick.is_some_and(|tick| tick >= aged))
                            == Some(true)
                    })
                });
                age(&mut h, 58);
            }
        }
    } else {
        let room =
            h.cx.update(|_, cx| voice.read(cx).session.as_ref().unwrap().subscribe_room());
        rt.block_on(async {
            tokio::time::timeout(WAIT, async {
                let mut room = room.await.unwrap();
                rtc.send_replace(false);
                // Reconnecting fires *before* resume. Only a full restart
                // after the failed resume drops the still-connected peer.
                while !matches!(
                    room.recv().await.unwrap(),
                    livekit::RoomEvent::ParticipantDisconnected(_)
                ) {}
            })
            .await
            .expect("LiveKit did not escalate from resume to full reconnect");
        });
    }
    rtc.send_replace(true);
    online.send_replace(true);
    reconnect(&mut h, generation);
    restored(&mut h);
    if outage == Outage::CaptureExpired {
        // Observe the entire outage through fresh microphone playback. A
        // stale publication can disappear before a subscription even starts.
        rt.block_on(walt.wait_more_frames(me, TrackSource::Microphone, 100, WAIT))
            .unwrap();
        let log = walt.log();
        assert!(
            !log[before..].iter().any(|e| e == "reconnecting"
                || (e.starts_with("remote published") && !e.contains("Microphone"))),
            "{log:?}"
        );
        assert!(h.cx.update(|_, cx| {
            voice
                .read(cx)
                .read(|s| s.camera.is_none() && s.sharing.is_none())
                .unwrap()
        }));
        for source in [1, 3, 4] {
            assert!(
                !log[before..]
                    .iter()
                    .any(|e| e.starts_with(&format!("subscribed ({me}, {source}) "))),
                "{log:?}"
            );
        }
        h.cx.update(|_, cx| {
            voice.update(cx, |v, cx| {
                v.prefs.camera = Some("ripcord:synthetic".into());
                v.set_camera(true, cx);
                v.share(ShareSource::Synthetic, ShareSound::System, cx);
            })
        });
    }
    h.wait_until("peer subscribed to four new publications", |_| {
        original.iter().all(|(source, sid)| {
            let now = walt.received(me, *source);
            now.live && now.sid.as_ref().is_some_and(|new| new != sid)
        })
    });
    check(&mut h, &walt);
    if disconnect.is_some() {
        h.cx.update(|_, cx| voice.update(cx, |v, cx| drop(v.leave(cx))));
        h.wait_until("seat released", |_| client.state().my_voice().is_none());
        assert!(h.cx.debug_bounds("camera-preview").is_none());
        assert!(h.cx.debug_bounds("screen-preview").is_none());
        assert!(h.cx.update(|_, cx| {
            let v = voice.read(cx);
            v.preview.read(cx).frame.is_none() && v.screen_preview.read(cx).frame.is_none()
        }));
        rt.block_on(walt.close());
        return;
    }

    // Observe the entire replacement, including any short-lived publications.
    // Only the desktop goes through the proxy. The peer proves LiveKit itself
    // is ready before we let the desktop authenticate on the new server.
    let restart = |server: &mut OwnServer, h: &mut Harness| {
        let generation = client.generation();
        online.send_replace(false);
        rtc.send_replace(false);
        server.run();
        h.wait_until("LiveKit ready", |_| {
            std::fs::read_to_string(server.data.0.join("server.log"))
                .unwrap()
                .contains("livekit-server ready")
        });
        let observer = peer();
        if outage != Outage::MediaLate {
            rtc.send_replace(true);
        }
        online.send_replace(true);
        reconnect(h, generation);
        rt.block_on(client.request::<SendMessage>(SendMessageParams {
            channel_id: h.cx.update(|_, cx| chat.read(cx).selected).unwrap(),
            content: unique("reconnected"),
            files: vec![],
        }))
        .unwrap();
        h.wait_until("desktop requested its seat", |_| restores(server) > 0);
        if outage == Outage::MediaLate {
            wait_for_replacement_retry(h, server);
        }
        observer
    };
    let heal = |server: &OwnServer, h: &mut Harness| {
        if outage == Outage::MediaLate {
            h.cx.executor().advance_clock(Duration::from_secs(10));
            h.wait_until("still retrying while media is down", |_| {
                failed_replacements(server) >= 3
            });
            assert_eq!(
                voice_requests(server, "voice.leave"),
                0,
                "left before /rtc recovered"
            );
            assert!(client.state().my_voice().is_some());
            rtc.send_replace(true);
        }
        restored(h);
        assert_eq!(voice_requests(server, "voice.leave"), 0);
    };

    // A new seat and new publication SIDs, even for the same callers.
    let (_sounds, cues) = h.sounds(&voice);
    rt.block_on(walt.close());
    drop((conn, events));
    server.stop();
    h.wait_until("server offline", |_| client.status() != Status::Connected);
    let (walt, conn, events) = restart(&mut server, &mut h);
    heal(&server, &mut h);
    check(&mut h, &walt);
    assert_eq!(cues.try_iter().collect::<Vec<_>>(), [Sound::Disconnect]);
    let newcomer = register(&auth, &rt, &unique("newcomer"));
    let (new_conn, ready, _events) = rt.block_on(auth.connect(&newcomer.token)).unwrap();
    rt.block_on(new_conn.request::<VoiceJoin>(VoiceJoinParams {
        channel_id: channel,
        ..Default::default()
    }))
    .unwrap();
    h.wait_until("new caller", |_| {
        client.state().voice.contains_key(&ready.me.id)
    });
    h.wait_until("new caller cue", |_| {
        cues.try_recv().is_ok_and(|s| s == Sound::Join)
    });

    // Stop either while offline or between failed replacement attempts.
    let walt_id = walt.user_id;
    rt.block_on(walt.close());
    drop((conn, events));
    server.stop();
    h.wait_until("server offline", |_| client.status() != Status::Connected);
    let observer = (outage == Outage::MediaLate).then(|| restart(&mut server, &mut h));
    h.cx.update(|_, cx| {
        voice.update(cx, |v, cx| {
            v.stop_sharing(cx);
            v.set_camera(false, cx);
            v.watch(walt_id, TrackSource::Screenshare, false, cx);
            v.set_muted(true, cx);
        })
    });
    let (walt, _conn, _events) = observer.unwrap_or_else(|| restart(&mut server, &mut h));
    heal(&server, &mut h);
    h.wait_until("new muted seat", |_| {
        client.state().my_voice().is_some_and(|s| s.state.mic_muted)
    });
    let before = h.cx.update(|_, cx| {
        voice
            .read(cx)
            .session
            .as_ref()
            .unwrap()
            .fake_playback()
            .loud
    });
    h.wait_until("hearing the other participant while muted", |cx| {
        cx.update(|_, cx| {
            let v = voice.read(cx);
            v.video_of(walt.user_id, TrackSource::Screenshare).is_some()
                && v.session.as_ref().unwrap().fake_playback().loud > before + 100
        })
    });
    assert!(h.cx.update(|_, cx| {
        voice
            .read(cx)
            .read(|s| {
                s.camera.is_none()
                    && s.preview().is_none()
                    && s.sharing.is_none()
                    && s.screen_preview().is_none()
                    && s.watching.is_empty()
            })
            .unwrap()
    }));
    assert!(h.cx.debug_bounds("camera-preview").is_none());
    assert!(h.cx.debug_bounds("screen-preview").is_none());
    assert!(
        !walt
            .log()
            .iter()
            .any(|e| e.starts_with("remote published") && !e.contains("Microphone"))
    );
    assert_eq!(walt.received(me, TrackSource::Camera).frames, 0);
    assert_eq!(walt.received(me, TrackSource::Screenshare).frames, 0);
    assert_eq!(walt.received(me, TrackSource::ScreenshareAudio).frames, 0);
    assert!(walt.received(me, TrackSource::Microphone).peak < 1000);
    h.cx.update(|_, cx| voice.update(cx, |v, cx| drop(v.leave(cx))));
    h.wait_until("seat released", |_| client.state().my_voice().is_none());
    rt.block_on(walt.close());
    server.stop();
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn upload_scrollbar_leaves_remove_buttons_clickable_at_small_zoom() {
    let server = OwnServer::start();
    let dir = Arc::new(TempDir(std::env::temp_dir().join(unique("small-uploads-"))));
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(dir.0.join("zoom-percent"), "80").unwrap();
    let mut h = open_app_in(dir, Arc::new(TestVault::default()));
    h.enter(&server.url(), "owner", false);
    let chat = h.chat_view();
    for n in 0..4 {
        let path = h._dir.0.join(format!("notes{n}.txt"));
        std::fs::write(&path, format!("notes {n}")).unwrap();
        h.cx.update(|w, cx| chat.update(cx, |c, cx| c.attach(path, w, cx)));
    }
    h.wait_until("four attachments", |cx| {
        cx.update(|_, cx| chat.read(cx).draft.pending.len() == 4)
    });
    h.click("remove-pending-1");
    assert_eq!(h.cx.update(|_, cx| chat.read(cx).draft.pending.len()), 3);
    let missing = h._dir.0.join("missing.txt");
    h.cx.update(|w, cx| chat.update(cx, |c, cx| c.attach(missing, w, cx)));
    h.wait_until("failed attachment", |cx| {
        cx.debug_bounds("dismiss-upload-0").is_some()
    });
    h.click("dismiss-upload-0");
    assert!(h.cx.debug_bounds("dismiss-upload-0").is_none());
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn chat_feedback_history_failure_and_upload_retry() {
    // Its own server, so the channel holds only the rows this flow sends.
    let server = OwnServer::start();
    let mut h = open_app();
    h.sign_in_at(&server.url(), &unique("nia"));
    let chat = h.chat_view();
    let list = h.cx.update(|_, cx| chat.read(cx).messages.clone());
    let channel = h.cx.update(|_, cx| chat.read(cx).selected);
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let target = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(target, Default::default());
        cx.run_until_parked();
    };
    let l = list.clone();
    h.wait_until("the first page", |cx| cx.update(|_, cx| l.read(cx).loaded));

    // The seeded welcome message is history. Only the second channel is empty.
    assert!(h.cx.debug_bounds("channel-welcome").is_none());
    let empty = h.cx.update(|_, cx| {
        chat.read(cx)
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Text && Some(c.id) != channel)
            .unwrap()
            .id
    });
    h.cx.update(|_, cx| list.update(cx, |l, cx| l.open(Some(empty), cx)));
    h.wait_until("the empty channel welcome", |cx| {
        cx.debug_bounds("channel-welcome").is_some()
    });

    // A history request the server refuses reads as a failure with Try
    // again, not as an empty channel, and retrying asks again.
    h.cx.update(|_, cx| list.update(cx, |l, cx| l.open(Some(i64::MAX), cx)));
    h.wait_until("the history error", |cx| {
        cx.update(|_, cx| l.read(cx).error.is_some())
    });
    assert!(!h.cx.update(|_, cx| list.read(cx).loaded));
    assert!(h.cx.debug_bounds("channel-welcome").is_none());
    assert_eq!(
        h.cx.update(|_, cx| list.read(cx).error.clone()).unwrap().0,
        MessageError::Retryable("You don\u{2019}t have access to this channel.".into())
    );
    click(h.cx, "retry-history");
    h.wait_until("the retried history error", |cx| {
        cx.update(|_, cx| l.read(cx).error.is_some() && !l.read(cx).loading)
    });
    h.cx.update(|_, cx| list.update(cx, |l, cx| l.open(channel, cx)));
    h.wait_until("the channel back", |cx| {
        cx.update(|_, cx| l.read(cx).loaded && l.read(cx).error.is_none())
    });

    // An older page that fails is not asked for again each time the top row
    // draws, and Retry asks for that same page, keeping the rows shown.
    let client = h.cx.update(|_, cx| chat.read(cx).client.clone());
    let rt = tokio();
    for content in ["one", "two"] {
        rt.block_on(client.request::<SendMessage>(SendMessageParams {
            channel_id: channel.unwrap(),
            content: content.into(),
            files: Vec::new(),
        }))
        .unwrap();
    }
    h.wait_until("both rows", |cx| {
        cx.update(|_, cx| {
            l.read(cx)
                .messages
                .last()
                .is_some_and(|m| m.content == "two")
        })
    });
    let older_page = h.cx.update(|_, cx| {
        list.update(cx, |l, cx| {
            // Only a reload would put the server's text back.
            let newest = l.messages.last_mut().unwrap();
            newest.content = "kept".into();
            let cursor = format!("{}.{}", newest.created_at, newest.id);
            l.next_cursor = Some("not-a-cursor".into());
            l.load_older(cx);
            cursor
        })
    });
    h.wait_until("the older page error", |cx| {
        cx.update(|_, cx| l.read(cx).error.as_ref().is_some_and(|e| e.1) && !l.read(cx).loading)
    });
    // The page is available again, but the top row redrawing does not fetch it.
    h.cx.update(|_, cx| list.update(cx, |l, _| l.next_cursor = Some(older_page)));
    for _ in 0..10 {
        h.cx.update(|window, _| window.refresh());
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
    }
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| l.read(cx).error.is_some() && !l.read(cx).loading));
    click(h.cx, "retry-history");
    h.wait_until("the older page", |cx| {
        cx.update(|_, cx| l.read(cx).error.is_none() && !l.read(cx).loading)
    });
    assert_eq!(
        h.cx.update(|_, cx| l.read(cx).messages.last().unwrap().content.clone()),
        "kept"
    );

    // A failed upload stays by the composer; Retry uploads it again and
    // Dismiss drops it without touching the attachments.
    std::fs::create_dir_all(&h._dir.0).unwrap();
    let later = h._dir.0.join("later.png");
    let c = chat.clone();
    let counts = move |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            (
                c.read(cx).draft.failed.len(),
                c.read(cx).draft.pending.len(),
            )
        })
    };
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.attach(later.clone(), window, cx)));
    h.wait_until("the failed upload", |cx| counts(cx) == (1, 0));
    assert!(h.cx.debug_bounds("send-message").is_none());
    image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]))
        .save(&later)
        .unwrap();
    click(h.cx, "retry-upload-0");
    h.wait_until("the retried upload", |cx| counts(cx) == (0, 1));
    assert!(h.cx.debug_bounds("send-message").is_some());
    let missing = h._dir.0.join("missing.png");
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.attach(missing, window, cx)));
    h.wait_until("another failed upload", |cx| counts(cx) == (1, 1));
    click(h.cx, "dismiss-upload-0");
    assert_eq!(counts(h.cx), (0, 1));
    click(h.cx, "remove-pending-0");
    assert!(h.cx.debug_bounds("send-message").is_none());

    // A blank draft leaves the bar quiet. Multiline text grows it upwards,
    // and clicking Send returns focus to the same field for the next draft.
    let input =
        h.cx.update(|_, cx| chat.read(cx).composer.read(cx).input.clone());
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.focus(window, cx)));
    h.cx.simulate_input("   ");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("send-message").is_none());
    let bar = h.cx.debug_bounds("composer-bar").unwrap();
    assert_eq!(bar.size.height, gpui::px(52.));
    assert_eq!(
        bar.bottom() + gpui::px(12.),
        h.cx.debug_bounds("chat-pane").unwrap().bottom()
    );
    h.cx.simulate_input("first");
    h.cx.simulate_keystrokes("shift-enter");
    h.cx.simulate_input("second");
    h.cx.run_until_parked();
    let multiline = h.cx.debug_bounds("composer-bar").unwrap();
    assert!(multiline.size.height > bar.size.height);
    assert_eq!(multiline.bottom(), bar.bottom());
    click(h.cx, "send-message");
    h.wait_until("multiline send", |cx| {
        cx.debug_bounds("send-message").is_none()
            && cx.update(|_, cx| {
                l.read(cx)
                    .messages
                    .last()
                    .is_some_and(|m| m.content == "first\nsecond")
            })
    });
    h.cx.simulate_input("next draft");
    assert_eq!(
        h.cx.update(|_, cx| input.read(cx).value().to_string()),
        "next draft"
    );
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn direct_block_leaves_only_my_reaction_clickable() {
    let server = OwnServer::with_owner("bob");
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let mut tokens = register(&auth, &rt, "bob");
    let bob = rt.block_on(Client::connect(auth, &mut tokens)).unwrap();
    let mut h = open_app();
    h.cx.simulate_accessibility_activation();
    h.sign_in_at(&server.url(), "alice");
    let chat = h.chat_view();
    let (me, list) = h.cx.update(|_, cx| {
        let c = chat.read(cx);
        (c.state.me.id, c.messages.clone())
    });
    let message = rt
        .block_on(bob.request::<SendDirect>(SendDirectParams {
            peer_id: me,
            content: "Meet at ten?".into(),
            files: vec![],
        }))
        .unwrap();
    rt.block_on(bob.request::<ToggleReaction>(ToggleReactionParams {
        message_id: message.id,
        emoji: "👍".into(),
    }))
    .unwrap();
    let row: &'static str = format!("direct-{}", message.channel_id).leak();
    let chip: &'static str = format!("react-{}-0", message.id).leak();
    let picker: &'static str = format!("react-{}", message.id).leak();
    h.wait_until("pair row", |cx| cx.debug_bounds(row).is_some());
    h.click(row);
    h.wait_until("peer chip", |cx| cx.debug_bounds(chip).is_some());
    let both = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| list.read(cx).messages[0].reactions.len() == 2)
    };
    h.click(chip);
    h.wait_until("both reacted", both);
    h.right_click(row);
    assert!(h.shows_hand("dropdown-option-Conversation details"));
    h.click("dropdown-option-Conversation details");
    h.click("details-block");
    h.click("confirm-block");
    h.wait_until("blocked", |cx| cx.debug_bounds("direct-unblock").is_some());
    assert!(h.cx.debug_bounds(picker).is_none());
    let state = bob.state();
    let role = state.roles.values().find(|r| r.is_default).unwrap();
    let permissions = |permissions| {
        rt.block_on(bob.request::<UpdateRole>(UpdateRoleParams {
            role_id: role.id,
            name: role.name.clone(),
            color: role.color.clone(),
            permissions,
        }))
        .unwrap();
    };
    permissions(vec![Permission::ReactToMessages]);
    h.wait_until("react-only role", |cx| {
        cx.update(|_, cx| !chat.read(cx).state.has_permission(Permission::SendMessages))
    });
    h.click(chip);
    h.wait_until("only Bob's reaction remains", |cx| {
        cx.update(|_, cx| matches!(list.read(cx).messages[0].reactions.as_slice(), [r] if r.user_id == bob.state().me.id))
            && cx.debug_bounds(chip).is_none()
    });
    h.accessible("Button", "👍, 1");
    h.click("direct-unblock");
    h.wait_until("unblocked without send permission", |cx| {
        cx.debug_bounds("direct-restriction").is_some()
            && cx.debug_bounds("direct-unblock").is_none()
    });
    assert!(h.cx.debug_bounds(chip).is_none());
    assert!(h.cx.debug_bounds(picker).is_none());
    permissions(role.permissions.clone());
    h.wait_until("reactions restored", |cx| cx.debug_bounds(picker).is_some());
    h.click(chip);
    h.wait_until("added after unblocking", both);
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn direct_edit_keeps_rejected_and_newer_input() {
    let server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let mut tokens = register(&auth, &rt, "bob");
    let bob = rt.block_on(Client::connect(auth, &mut tokens)).unwrap();
    let mut h = open_app();
    h.cx.simulate_accessibility_activation();
    h.sign_in_at(&server.url(), "alice");
    let chat = h.chat_view();
    let list = h.cx.update(|window, cx| {
        chat.update(cx, |c, cx| {
            c.message_peer(bob.state().me.id, window, cx);
            c.send("original".into(), window, cx);
            c.messages.clone()
        })
    });
    h.wait_until("own DM", |cx| {
        cx.update(|_, cx| {
            let list = list.read(cx);
            list.loaded
                && list
                    .messages
                    .first()
                    .is_some_and(|m| m.content == "original")
        })
    });
    let id = h.cx.update(|window, cx| {
        window.clear_notifications(cx);
        list.read(cx).messages[0].id
    });
    // The last suggestion overlaps the dialog and must receive the click.
    h.edit_message(id, "@");
    h.cx.run_until_parked();
    h.click("completion-1");
    h.cx.update(|window, cx| {
        assert_eq!(window.focused_input(cx).unwrap().value(cx).trim(), "@bob");
    });
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();

    let too_long = "x".repeat(4001);
    h.edit_message(id, &too_long);
    h.cx.simulate_keystrokes("enter");
    h.wait_until("server rejected the edit", |cx| {
        cx.update(|window, cx| !window.notifications(cx).is_empty())
    });
    h.accessible("Dialog", "Edit message");
    h.cx.update(|window, cx| {
        assert_eq!(
            window.focused_input(cx).unwrap().value(cx).as_ref(),
            too_long
        );
        assert_eq!(list.read(cx).messages[0].content, "original");
    });

    // Dispatch the next input before running the executor that delivers the reply.
    h.cx.simulate_keystrokes("backspace");
    let enter = gpui::Keystroke::parse("enter").unwrap();
    h.cx.update(|window, cx| window.dispatch_keystroke(enter.clone(), cx));
    h.cx.update(|window, cx| window.dispatch_keystroke(gpui::Keystroke::parse("y").unwrap(), cx));
    let limit = "x".repeat(4000);
    h.wait_until("the corrected edit saved", |cx| {
        cx.update(|_, cx| list.read(cx).messages[0].content == limit)
    });
    h.cx.update(|window, cx| {
        assert_eq!(
            window.focused_input(cx).unwrap().value(cx).as_ref(),
            format!("{limit}y")
        );
    });

    h.cx.dispatch_action(gpui_component::input::SelectAll);
    h.cx.simulate_input("amended");
    h.cx.update(|window, cx| window.dispatch_keystroke(enter, cx));
    let other = h
        .cx
        .update(|window, cx| window.open_dialog(cx, |dialog, _, _| dialog.title("Another dialog")));
    h.wait_until("the final edit saved", |cx| {
        cx.update(|_, cx| list.read(cx).messages[0].content == "amended")
    });
    h.accessible("Dialog", "Another dialog");
    h.cx.update(|window, cx| window.close_dialog_by_id(other, cx));
    h.wait_until("the editor closed on success", |cx| {
        cx.update(|window, cx| !window.has_active_dialog(cx))
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn direct_drafts_late_results_unread_and_reconnect() {
    let server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let mut tokens = register(&auth, &rt, &unique("bob"));
    let bob = rt
        .block_on(Client::connect(auth.clone(), &mut tokens))
        .unwrap();
    let peer = bob.state().me.id;
    let _offline = register(&auth, &rt, &unique("carol"));
    let (proxy, online) = rt.block_on(signalling_proxy(server.port));
    let mut h = open_app();
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(760.)));
    h.sign_in_at(&proxy, &unique("alice"));
    let chat = h.chat_view();
    h.cx.simulate_accessibility_activation();
    h.click("members-button");
    let (channel, me, composer, list) = h.cx.update(|window, cx| {
        window.activate_window();
        let c = chat.read(cx);
        (
            c.selected.unwrap(),
            c.state.me.id,
            c.composer.clone(),
            c.messages.clone(),
        )
    });
    let input = h.cx.update(|_, cx| composer.read(cx).input.clone());
    let file = h._dir.0.join("for-channel.png");
    std::fs::create_dir_all(&h._dir.0).unwrap();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]))
        .save(&file)
        .unwrap();
    // Switch in the very same update: the upload cannot have finished on
    // the UI thread. A DM must neither inherit it nor accept a new one.
    h.cx.update(|window, cx| {
        input.update(cx, |i, cx| i.set_value("same text", window, cx));
        chat.update(cx, |c, cx| {
            c.attach(file.clone(), window, cx);
            assert_eq!(c.draft.uploading, 1);
            c.message_peer(peer, window, cx);
            assert_eq!(c.selected, None);
            assert!(c.composer.read(cx).wire(cx).is_empty());
            c.attach(file, window, cx);
            assert_eq!(c.draft.uploading, 0);
            assert!(c.state.directs.is_empty());
        });
        input.update(cx, |i, cx| i.focus(window, cx));
    });
    h.cx.simulate_input("@");
    assert_eq!(
        h.cx.update(|_, cx| composer.read(cx).completions().len()),
        2
    );
    assert!(bob.state().directs.is_empty());
    // A late send success must not clear the identical channel draft.
    h.cx.update(|window, cx| {
        input.update(cx, |i, cx| i.set_value("same text", window, cx));
        chat.update(cx, |c, cx| {
            c.send(composer.read(cx).wire(cx), window, cx);
            c.select(Some(channel), window, cx);
        });
    });
    h.wait_until("DM created, upload returned to channel", |cx| {
        cx.update(|_, cx| {
            let c = chat.read(cx);
            c.state.directs.len() == 1
                && c.draft.pending.len() == 1
                && !bob.state().directs.is_empty()
        })
    });
    assert_eq!(h.cx.update(|_, cx| composer.read(cx).wire(cx)), "same text");
    assert_eq!(h.cx.update(|_, cx| chat.read(cx).selected), Some(channel));
    let pair = bob.state().visible_directs()[0].id;
    assert!(pair < 0);
    let reply = |content: &str| {
        rt.block_on(bob.request::<SendMessage>(SendMessageParams {
            channel_id: pair,
            content: content.into(),
            files: vec![],
        }))
        .unwrap()
    };
    let incoming = reply("hello");
    h.wait_until("unread DM", |cx| {
        cx.update(|_, cx| {
            chat.read(cx)
                .state
                .read_states
                .get(&pair)
                .is_some_and(|r| r.unread_count == 1)
        })
    });
    h.click(format!("direct-{pair}").leak());
    h.wait_until("cursor through the visible reply", |cx| {
        cx.update(|_, cx| {
            let c = chat.read(cx);
            let read = &c.state.read_states[&pair];
            c.selected == Some(pair)
                && read.unread_count == 0
                && read.last_read_message_id == Some(incoming.id)
                && composer.read(cx).wire(cx).is_empty()
                && list.read(cx).loaded
        })
    });
    h.cx.update(|_, cx| {
        let rows = &list.read(cx).messages;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].content, "same text");
        assert!(rows[0].files.is_empty() && rows[0].id < incoming.id && incoming.id < 0);
        assert!(chat.read(cx).draft.pending.is_empty());
    });
    // Only the server knows about a block from the other end. Keep the
    // draft editable: lifting that block won't emit an event to this user.
    let block = |blocked| {
        rt.block_on(bob.request::<SetDirectBlock>(SetDirectBlockParams {
            user_id: me,
            blocked,
        }))
        .unwrap()
    };
    block(true);
    h.cx.update(|window, cx| {
        input.update(cx, |i, cx| i.set_value("try again", window, cx));
        composer.update(cx, |c, cx| c.submit(window, cx));
    });
    h.wait_until("send refused", |cx| {
        cx.debug_bounds("direct-unavailable").is_some()
    });
    h.accessible("Label", "This conversation is unavailable.");
    assert!(h.cx.debug_bounds("retry-send").is_none());
    assert!(h.cx.debug_bounds("direct-unblock").is_none());
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.select(Some(channel), window, cx)));
    h.click(format!("direct-{pair}").leak());
    h.wait_until("refused draft restored", |cx| {
        cx.update(|_, cx| list.read(cx).loaded && composer.read(cx).wire(cx) == "try again")
    });
    block(false);
    h.cx.update(|window, cx| composer.update(cx, |c, cx| c.submit(window, cx)));
    h.wait_until("manual send delivered once", |cx| {
        cx.update(|_, cx| {
            composer.read(cx).wire(cx).is_empty() && list.read(cx).messages.len() == 3
        })
    });
    h.cx.deactivate_window();
    let background = reply("while unfocused");
    h.wait_until("unread even at the end of the inactive DM", |cx| {
        cx.update(|window, cx| {
            !window.is_window_active()
                && list
                    .read(cx)
                    .messages
                    .last()
                    .is_some_and(|m| m.id == background.id)
                && chat.read(cx).state.read_states[&pair].unread_count == 1
        })
    });
    h.cx.update(|window, _| window.activate_window());
    h.wait_until(
        "focus clears unread through the latest visible message",
        |cx| {
            cx.update(|window, cx| {
                let read = &chat.read(cx).state.read_states[&pair];
                window.is_window_active()
                    && read.unread_count == 0
                    && read.last_read_message_id == Some(background.id)
            })
        },
    );
    let member: &'static str = format!("member-{peer}").leak();
    h.click("direct-details");
    let covered = reply("behind details");
    h.wait_until("message loaded behind details", |cx| {
        cx.update(|_, cx| {
            list.read(cx)
                .messages
                .last()
                .is_some_and(|m| m.id == covered.id)
        })
    });
    // Swapping dialogs must not briefly mark the conversation read.
    h.click("details-block");
    let next = reply("behind the confirmation");
    h.wait_until("second covered message", |cx| {
        cx.update(|_, cx| {
            list.read(cx)
                .messages
                .last()
                .is_some_and(|m| m.id == next.id)
        })
    });
    h.cx.update(|window, cx| {
        assert!(window.is_window_active() && window.has_active_dialog(cx));
        let read = &chat.read(cx).state.read_states[&pair];
        assert_eq!(read.unread_count, 2);
        assert_eq!(read.last_read_message_id, Some(background.id));
    });
    h.cx.simulate_keystrokes("escape");
    h.wait_until("dismissal marks both visible messages read", |cx| {
        cx.update(|_, cx| {
            let read = &chat.read(cx).state.read_states[&pair];
            read.unread_count == 0 && read.last_read_message_id == Some(next.id)
        })
    });

    // Even at 1120px Members covers the DM. Wait for a second delivery so a
    // premature read receipt for the first has time to come back.
    h.click("members-button");
    assert!(h.cx.update(|window, cx| window.has_active_sheet(cx)));
    let mut latest = next.id;
    for text in ["behind members", "still behind members"] {
        latest = reply(text).id;
        h.wait_until("message covered by Members", |cx| {
            cx.update(|_, cx| {
                list.read(cx)
                    .messages
                    .last()
                    .is_some_and(|m| m.id == latest)
            })
        });
    }
    h.cx.update(|window, cx| {
        assert!(window.is_window_active() && window.has_active_sheet(cx));
        let read = &chat.read(cx).state.read_states[&pair];
        assert_eq!(read.unread_count, 2);
        assert_eq!(read.last_read_message_id, Some(next.id));
    });
    h.cx.simulate_keystrokes("escape");
    h.wait_until("Escape reveals and reads the DM", |cx| {
        cx.update(|window, cx| {
            let read = &chat.read(cx).state.read_states[&pair];
            read.unread_count == 0
                && read.last_read_message_id == Some(latest)
                && !window.has_active_sheet(cx)
        })
    });
    h.click("direct-details");
    h.click("details-block");
    h.click("confirm-block");
    h.wait_until("blocked banner and disabled composer", |cx| {
        cx.debug_bounds("direct-unblock").is_some()
            && cx.update(|_, cx| {
                chat.read(cx).state.blocked_user_ids.contains(&peer)
                    && !input.read(cx).is_editable()
            })
    });
    h.accessible("Status", "You blocked ");
    h.click("direct-unblock");
    h.wait_until("unblocked", |cx| {
        cx.update(|_, cx| input.read(cx).is_editable())
    });
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.select(Some(channel), window, cx)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("members-rail").is_none());
    assert!(h.cx.debug_bounds("pair-start").is_none());
    h.click("members-button");
    assert!(h.cx.debug_bounds("members-rail").is_some());
    h.click(member);
    h.click("profile-message");
    assert_eq!(h.cx.update(|_, cx| chat.read(cx).selected), Some(pair));
    online.send_replace(false);
    h.wait_until("desktop disconnected", |cx| {
        cx.update(|_, cx| chat.read(cx).client.status() == Status::Reconnecting)
    });
    let gap = reply("while away");
    online.send_replace(true);
    h.wait_until("open DM reloaded and marked read", |cx| {
        cx.update(|_, cx| {
            let c = chat.read(cx);
            c.selected == Some(pair)
                && list
                    .read(cx)
                    .messages
                    .last()
                    .is_some_and(|m| m.id == gap.id)
                && c.state.read_states[&pair].last_read_message_id == Some(gap.id)
        })
    });
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn direct_group_retry_keeps_the_fork_and_respects_later_navigation() {
    let server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let connect = |name| {
        let mut tokens = register(&auth, &rt, name);
        rt.block_on(Client::connect(auth.clone(), &mut tokens))
            .unwrap()
    };
    let bob = connect("bob");
    let peer = bob.state().me.id;
    let carol = connect("carol").state().me.id;
    let dave = connect("dave").state().me.id;
    // Only the server knows that two of Alice’s recipients cannot share a group.
    rt.block_on(bob.request::<SetDirectBlock>(SetDirectBlockParams {
        user_id: carol,
        blocked: true,
    }))
    .unwrap();
    let mut h = open_app();
    h.cx.simulate_accessibility_activation();
    h.sign_in_at(&server.url(), "alice");
    let chat = h.chat_view();
    let channel = h.cx.update(|window, cx| {
        let channel = chat.read(cx).selected.unwrap();
        chat.update(cx, |c, cx| c.message_peer(peer, window, cx));
        channel
    });
    h.click("direct-details");
    h.click("start-new-group");
    h.click(format!("recipient-{carol}").leak());
    let pick_dave: &'static str = format!("recipient-{dave}").leak();
    h.click(pick_dave);
    h.cx.simulate_keystrokes("tab tab tab");
    h.cx.simulate_input("Saturday");
    h.click("confirm-recipients");
    h.wait_until("server rejected the group", |cx| {
        cx.debug_bounds("create-group-error").is_some()
    });
    h.accessible("Label", "Can’t start this group. Try different recipients.");
    assert!(h.cx.debug_bounds(format!("locked-{peer}").leak()).is_some());
    assert!(h.cx.debug_bounds(format!("remove-{dave}").leak()).is_some());
    h.click(format!("remove-{carol}").leak());
    assert!(h.cx.debug_bounds("create-group-error").is_none());

    // Send both activations before the executor can deliver the first reply.
    let submit = |window: &mut gpui::Window, cx: &mut gpui::App| {
        let keystroke = gpui::Keystroke::parse("enter").unwrap();
        window.dispatch_keystroke(keystroke.clone(), cx);
        window.dispatch_event(
            gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
            cx,
        );
    };
    h.cx.simulate_keystrokes("tab tab tab tab");
    h.cx.update(|window, cx| {
        submit(window, cx);
        submit(window, cx);
        assert!(window.has_active_dialog(cx));
    });
    h.wait_until("corrected group opened", |cx| {
        cx.update(|window, cx| {
            !window.has_active_dialog(cx) && chat.read(cx).selected.is_some_and(|id| id < 0)
        })
    });
    let group = h.cx.update(|_, cx| {
        let c = chat.read(cx);
        let group = &c.state.directs[&c.selected.unwrap()];
        assert_eq!(group.name.as_deref(), Some("Saturday"));
        assert_eq!(group.member_ids.len(), 3);
        assert!(group.member_ids.contains(&peer) && group.member_ids.contains(&dave));
        group.id
    });

    // A reply may close its own picker under a newer dialog, but must leave
    // both the new dialog and the conversation behind it alone.
    let pick_bob: &'static str = format!("recipient-{peer}").leak();
    let start = |h: &mut Harness| {
        h.click("new-message");
        h.click(pick_bob);
        h.click(pick_dave);
        h.cx.simulate_keystrokes("tab tab tab tab tab");
        h.cx.update(submit);
    };
    start(&mut h);
    let other = h
        .cx
        .update(|window, cx| window.open_dialog(cx, |dialog, _, _| dialog.title("Another dialog")));
    h.wait_until("second group created behind another dialog", |cx| {
        cx.debug_bounds("confirm-recipients").is_none()
            && cx.update(|_, cx| chat.read(cx).state.directs.len() >= 2)
    });
    h.accessible("Dialog", "Another dialog");
    h.cx.update(|window, cx| {
        assert_eq!(chat.read(cx).selected, Some(group));
        assert_eq!(chat.read(cx).state.directs.len(), 2);
        window.close_dialog_by_id(other, cx);
    });
    start(&mut h);
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.select(Some(channel), window, cx)));
    h.wait_until("third group created after navigation", |cx| {
        cx.update(|window, cx| {
            !window.has_active_dialog(cx) && chat.read(cx).state.directs.len() == 3
        })
    });
    assert_eq!(h.cx.update(|_, cx| chat.read(cx).selected), Some(channel));

    // Dismissal alone does not change the chat's navigation serial.
    start(&mut h);
    h.cx.update(|window, cx| window.close_dialog(cx));
    h.wait_until("group arrived after dismissal", |cx| {
        cx.update(|_, cx| chat.read(cx).state.directs.len() == 4)
    });
    assert_eq!(h.cx.update(|_, cx| chat.read(cx).selected), Some(channel));
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn direct_profile_group_picker_block_and_leave_during_a_call() {
    let server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    // Two private identities share the fallback name, requiring ID suffixes.
    let mut tokens = register(&auth, &rt, "bob@example.org");
    let bob = rt
        .block_on(Client::connect(auth.clone(), &mut tokens))
        .unwrap();
    let peer = bob.state().me.id;
    let mut tokens = register(&auth, &rt, "carol@example.org");
    let carol = rt
        .block_on(Client::connect(auth, &mut tokens))
        .unwrap()
        .state()
        .me
        .id;
    let mut h = open_app();
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(760.)));
    h.sign_in_at(&server.url(), &unique("alice"));
    let chat = h.chat_view();
    let (voice, room, composer, list) = h.cx.update(|_, cx| {
        let c = chat.read(cx);
        let room = c
            .ordered_channels()
            .into_iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .unwrap()
            .id;
        (
            c.voice.clone(),
            room,
            c.composer.clone(),
            c.messages.clone(),
        )
    });
    h.cx.update(|window, cx| voice.update(cx, |v, cx| v.join(room, window, cx)));
    h.wait_until("joined voice", |cx| {
        cx.update(|_, cx| voice.read(cx).session.is_some())
    });
    let member: &'static str = format!("member-{peer}").leak();
    let other: &'static str = format!("member-{carol}").leak();
    h.click(member);
    h.click("profile-message");
    assert!(h.cx.debug_bounds(member).is_none());
    assert!(h.cx.debug_bounds("pair-start").is_some());
    assert!(h.cx.update(|_, cx| chat.read(cx).state.directs.is_empty()));
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.send("private".into(), window, cx)));
    h.wait_until("first send opens pair", |cx| {
        cx.debug_bounds("pair-start").is_some()
            && cx.update(|_, cx| {
                chat.read(cx).selected.is_some_and(|id| id < 0) && list.read(cx).messages.len() == 1
            })
    });
    let pair = h.cx.update(|_, cx| chat.read(cx).selected.unwrap());
    let input = h.cx.update(|_, cx| composer.read(cx).input.clone());
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value("pair draft", window, cx)));
    h.cx.simulate_accessibility_activation();
    assert!(h.cx.debug_bounds("start-new-group").is_none());
    let bob_name = format!("RipcordUser #{peer}");
    h.accessible("Label", "Your conversation starts here.");
    assert!(h.cx.debug_bounds("members-rail").is_none());
    h.click("members-button");
    assert!(h.cx.update(|window, cx| window.has_active_sheet(cx)));
    assert!(h.cx.debug_bounds(other).is_none());
    h.accessible("ListItem", &format!("{bob_name}, Online"));
    h.accessible("List", "Members, 2");
    h.cx.simulate_keystrokes("escape");
    h.accessible("Button", &format!("Conversation details for {bob_name},"));
    h.click("direct-details");
    h.accessible("Dialog", "Conversation details");
    h.accessible("ListItem", &format!("{bob_name}, Online"));
    assert!(
        h.cx.debug_bounds(format!("participant-{peer}").leak())
            .is_some()
    );
    assert!(
        h.cx.debug_bounds(format!("participant-{carol}").leak())
            .is_none()
    );
    assert!(h.cx.debug_bounds("leave-group").is_none());
    h.click("start-new-group");
    h.accessible(
        "Label",
        "This starts a separate group. Previous messages stay here.",
    );
    h.accessible(
        "Label",
        &format!("{bob_name}, already in this conversation"),
    );
    assert!(h.cx.debug_bounds(format!("locked-{peer}").leak()).is_some());
    assert!(
        h.cx.debug_bounds(format!("recipient-{peer}").leak())
            .is_none()
    );
    h.click("confirm-recipients");
    h.accessible("Button", &format!("RipcordUser #{carol}, Offline"));
    h.click(format!("recipient-{carol}").leak());
    h.accessible("Button", &format!("Remove RipcordUser #{carol}"));
    // Tab past the removable chip to the optional name. Enter must not discard the fork.
    h.cx.simulate_keystrokes("tab tab enter");
    h.click("confirm-recipients");
    h.wait_until("new group selected", |cx| {
        cx.update(|_, cx| {
            let c = chat.read(cx);
            c.selected
                .and_then(|id| c.state.directs.get(&id))
                .is_some_and(|d| d.kind == ChannelKind::GroupDirect && d.member_ids.len() == 3)
                && list.read(cx).loaded
        })
    });
    let group = h.cx.update(|_, cx| chat.read(cx).selected.unwrap());
    assert_ne!(pair, group);
    assert!(h.cx.debug_bounds("members-rail").is_some());
    assert!(h.cx.debug_bounds("pair-start").is_none());
    assert!(
        h.cx.update(
            |_, cx| list.read(cx).messages.is_empty() && composer.read(cx).wire(cx).is_empty()
        )
    );
    h.accessible(
        "Label",
        "Messages from other conversations aren’t shared here.",
    );
    rt.block_on(bob.request::<SignalTyping>(TypingParams { channel_id: group }))
        .unwrap();
    h.wait_until("typing identifies the right member", |cx| {
        cx.update(|_, cx| list.read(cx).typing_line() == Some(format!("{bob_name} is typing…")))
    });
    let sent = rt
        .block_on(bob.request::<SendMessage>(SendMessageParams {
            channel_id: group,
            content: format!("Hi <@{carol}>"),
            files: vec![],
        }))
        .unwrap();
    h.wait_until("group mention", |cx| {
        cx.update(|_, cx| {
            list.read(cx)
                .messages
                .last()
                .is_some_and(|m| m.id == sent.id)
        })
    });
    h.click("inbox-toggle");
    h.accessible("ListItem", &format!("{bob_name}, "));
    h.accessible("ListItem", &format!(": Hi @RipcordUser #{carol}"));
    h.click("inbox-toggle");
    h.click("direct-details");
    assert!(
        h.cx.debug_bounds(format!("participant-{carol}").leak())
            .is_some()
    );
    h.click("rename-group");
    h.click("rename-input");
    h.cx.simulate_input("Weekend");
    h.click("save-group-name");
    h.wait_until("renamed group", |cx| {
        cx.update(|_, cx| chat.read(cx).state.directs[&group].name.as_deref() == Some("Weekend"))
    });
    h.accessible("Button", "Conversation details for Weekend, 3 members");
    h.click("direct-details");
    h.click("rename-group");
    h.click("rename-input");
    h.cx.dispatch_action(gpui_component::input::SelectAll);
    h.cx.dispatch_action(gpui_component::input::Backspace);
    h.click("save-group-name");
    h.wait_until("cleared name", |cx| {
        cx.update(|_, cx| chat.read(cx).state.directs[&group].name.is_none())
    });
    let pick_bob: &'static str = format!("recipient-{peer}").leak();
    let pick_carol: &'static str = format!("recipient-{carol}").leak();
    h.click("new-message");
    h.click(pick_bob);
    assert_eq!(h.cx.update(|_, cx| chat.read(cx).selected), Some(group));
    h.cx.simulate_keystrokes("tab tab tab");
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    h.cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    h.cx.simulate_event(gpui::KeyUpEvent { keystroke });
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| chat.read(cx).selected), Some(pair));
    assert_eq!(
        h.cx.update(|_, cx| composer.read(cx).wire(cx)),
        "pair draft"
    );
    h.click("new-message");
    h.click(pick_bob);
    h.click(pick_carol);
    assert!(h.cx.debug_bounds("duplicate-group").is_some());
    h.click(format!("remove-{peer}").leak());
    assert!(h.cx.debug_bounds("duplicate-group").is_none());
    h.click(pick_bob);
    assert!(h.cx.debug_bounds("duplicate-group").is_some());
    h.click("confirm-recipients");
    h.wait_until("second independent group", |cx| {
        cx.update(|_, cx| {
            let c = chat.read(cx);
            c.selected
                .and_then(|id| c.state.directs.get(&id))
                .is_some_and(|d| {
                    d.id != group && d.kind == ChannelKind::GroupDirect && d.member_ids.len() == 3
                })
                && list.read(cx).loaded
                && list.read(cx).messages.is_empty()
        })
    });
    h.click(member);
    h.click("profile-block");
    h.accessible("AlertDialog", &format!("Block {bob_name}?"));
    h.click("confirm-block");
    h.wait_until("outgoing block", |cx| {
        cx.update(|_, cx| chat.read(cx).state.blocked_user_ids.contains(&peer))
    });
    h.click("new-message");
    assert!(h.cx.debug_bounds(pick_carol).is_some());
    assert!(h.cx.debug_bounds(pick_bob).is_none());
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    h.cx.update(|window, cx| chat.update(cx, |c, cx| c.send("still a group".into(), window, cx)));
    h.wait_until("existing group unaffected", |cx| {
        cx.update(|_, cx| {
            list.read(cx)
                .messages
                .iter()
                .any(|m| m.content == "still a group")
        })
    });
    let pair_row: &'static str = format!("direct-{pair}").leak();
    h.click(pair_row);
    assert!(!h.cx.update(|_, cx| input.read(cx).is_editable()));
    assert_eq!(
        h.cx.update(|_, cx| composer.read(cx).wire(cx)),
        "pair draft"
    );
    h.click("members-button");
    h.click(member);
    h.click("profile-block");
    h.wait_until("unblocked", |cx| {
        cx.update(|_, cx| input.read(cx).is_editable())
    });
    h.cx.simulate_keystrokes("escape");
    h.click(format!("direct-{group}").leak());
    h.click("direct-details");
    h.click("leave-group");
    assert!(h.cx.update(|_, cx| chat.read(cx).state.directs.contains_key(&group)));
    h.click("confirm-leave");
    h.wait_until("group removed without ending voice", |cx| {
        cx.update(|_, cx| {
            let c = chat.read(cx);
            !c.state.directs.contains_key(&group)
                && c.selected != Some(group)
                && list.read(cx).channel_id != Some(group)
                && voice.read(cx).session.is_some()
                && c.state
                    .my_voice()
                    .is_some_and(|seat| seat.channel_id == room)
        })
    });
    h.click(pair_row);
    h.wait_until("original conversation intact", |cx| {
        cx.update(|_, cx| {
            list.read(cx)
                .messages
                .first()
                .is_some_and(|m| m.content == "private")
                && composer.read(cx).wire(cx) == "pair draft"
        })
    });
    h.cx.update(|_, cx| voice.update(cx, |v, cx| drop(v.leave(cx))));
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn deleting_a_former_reactor_refreshes_the_open_group() {
    let server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let connect = |name| {
        let mut tokens = register(&auth, &rt, name);
        rt.block_on(Client::connect(auth.clone(), &mut tokens))
            .unwrap()
    };
    let owner = connect("owner");
    let peer = connect("olive");
    let user_id = peer.state().me.id;
    let mut h = open_app();
    h.sign_in_at(&server.url(), "sam");
    let chat = h.chat_view();
    let (me, list) = h.cx.update(|_, cx| {
        let c = chat.read(cx);
        (c.state.me.id, c.messages.clone())
    });
    let pair = rt
        .block_on(owner.request::<SendDirect>(SendDirectParams {
            peer_id: me,
            content: "still unread".into(),
            files: vec![],
        }))
        .unwrap()
        .channel_id;
    let channel_id = rt
        .block_on(owner.request::<CreateGroup>(CreateGroupParams {
            user_ids: vec![me, user_id],
            name: None,
        }))
        .unwrap()
        .id;
    let message_id = rt
        .block_on(owner.request::<SendMessage>(SendMessageParams {
            channel_id,
            content: "keep me".into(),
            files: vec![],
        }))
        .unwrap()
        .id;
    rt.block_on(peer.request::<ToggleReaction>(ToggleReactionParams {
        message_id,
        emoji: "👍".into(),
    }))
    .unwrap();
    rt.block_on(peer.request::<LeaveGroup>(LeaveGroupParams { channel_id }))
        .unwrap();
    let row: &'static str = format!("direct-{channel_id}").leak();
    h.wait_until("group row", |cx| cx.debug_bounds(row).is_some());
    h.click(row);
    let reaction_count = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            list.read(cx)
                .messages
                .iter()
                .find(|m| m.id == message_id)
                .map(|m| m.reactions.len())
        })
    };
    h.wait_until("reaction survives leaving", |cx| {
        reaction_count(cx) == Some(1)
    });
    rt.block_on(owner.request::<DeleteUser>(UserIdParams { user_id }))
        .unwrap();
    h.wait_until("only the reaction disappears", |cx| {
        reaction_count(cx) == Some(0)
    });
    assert_eq!(
        h.cx.update(|_, cx| chat.read(cx).state.read_states[&pair].unread_count),
        1
    );
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn direct_inbox_keeps_older_unread_and_explains_read_only_history() {
    let server = OwnServer::start();
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let connect = |name| {
        let mut tokens = register(&auth, &rt, name);
        rt.block_on(Client::connect(auth.clone(), &mut tokens))
            .unwrap()
    };
    let owner = connect("owner");
    let peer = connect("olive@example.org");
    let other = peer.state().me.id;
    let mut h = open_app();
    h.cx.simulate_accessibility_activation();
    h.cx.simulate_resize(gpui::size(gpui::px(820.), gpui::px(860.)));
    h.sign_in_at(&server.url(), "sam@example.org");
    let chat = h.chat_view();
    let (me, composer) = h.cx.update(|_, cx| {
        let c = chat.read(cx);
        (c.state.me.id, c.composer.clone())
    });
    let pair = rt
        .block_on(peer.request::<SendDirect>(SendDirectParams {
            peer_id: me,
            content: "keep this private".into(),
            files: vec![],
        }))
        .unwrap()
        .channel_id;
    let name = "Weekend plans 🥾 ".repeat(4).trim().to_owned();
    let mut groups = Vec::new();
    for _ in 0..7 {
        let group = rt
            .block_on(owner.request::<CreateGroup>(CreateGroupParams {
                user_ids: vec![me, other],
                name: Some(name.clone()),
            }))
            .unwrap();
        groups.push(group.id);
    }
    let row = |id: i64| -> &'static str { format!("direct-{id}").leak() };
    let pair_row = row(pair);
    let oldest = row(groups[0]);
    let newest = groups[6];
    h.wait_until("inbox limit", |cx| {
        cx.debug_bounds("show-all-directs").is_some()
    });
    // A 440px chat leaves the minimum rail. An unread badge replaces the
    // time without losing the peer's distinguishing suffix or activity label.
    h.cx.simulate_resize(gpui::size(gpui::px(680.), gpui::px(860.)));
    h.accessible(
        "ListItem",
        &format!("RipcordUser #{other}, Online, 1 unread, last activity"),
    );
    h.accessible(
        "ListItem",
        &format!("{name}, 3 members, 0 unread, last activity"),
    );
    h.accessible("Button", "Show all (8)");
    let badge = format!("direct-unread-{pair}").leak();
    let time = format!("direct-time-{pair}").leak();
    let unread = h.cx.debug_bounds(badge).unwrap();
    assert!(h.cx.debug_bounds(time).is_none());
    let group_time =
        h.cx.debug_bounds(format!("direct-time-{newest}").leak())
            .unwrap();
    assert_eq!(unread.right(), group_time.right());
    assert!(unread.right() <= h.cx.debug_bounds(pair_row).unwrap().right());
    assert!(h.cx.debug_bounds(oldest).is_none());
    for &id in &groups[1..] {
        assert!(h.cx.debug_bounds(row(id)).is_some());
    }
    h.click("show-all-directs");
    assert!(h.cx.debug_bounds(oldest).is_some());
    h.click("show-all-directs");
    assert!(h.cx.debug_bounds(oldest).is_none());
    h.click("inbox-toggle");
    assert!(h.cx.debug_bounds(pair_row).is_none());
    h.accessible("Button", "Direct Messages, 1 unread");
    h.click("inbox-toggle");
    h.click(row(newest));
    h.accessible(
        "Button",
        &format!("Conversation details for {name}, 3 members"),
    );
    let input = h.cx.update(|_, cx| composer.read(cx).input.clone());
    h.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value("stay here", window, cx)));
    let state = owner.state();
    let role = state.roles.values().find(|r| r.is_default).unwrap();
    let permissions = |permissions| {
        rt.block_on(owner.request::<UpdateRole>(UpdateRoleParams {
            role_id: role.id,
            name: role.name.clone(),
            color: role.color.clone(),
            permissions,
        }))
        .unwrap();
    };
    permissions(vec![]);
    h.wait_until("send permission revoked", |cx| {
        cx.debug_bounds("direct-restriction").is_some()
    });
    h.accessible("Status", "You don’t have permission to send messages");
    assert!(!h.cx.update(|_, cx| input.read(cx).is_editable()));
    permissions(role.permissions.clone());
    h.wait_until("send permission restored", |cx| {
        cx.update(|_, cx| input.read(cx).is_editable())
    });
    for user in [&owner, &peer] {
        rt.block_on(user.request::<LeaveGroup>(LeaveGroupParams { channel_id: newest }))
            .unwrap();
    }
    h.wait_until("alone in the group", |cx| {
        cx.debug_bounds("direct-restriction").is_some()
    });
    h.accessible("Status", "Everyone else has left this group.");
    h.accessible(
        "Button",
        &format!("Conversation details for {name}, 1 member"),
    );
    assert_eq!(h.cx.update(|_, cx| composer.read(cx).wire(cx)), "stay here");
    assert!(!h.cx.update(|_, cx| input.read(cx).is_editable()));
    h.cx.update(|window, _| window.activate_window());
    h.click(pair_row);
    h.wait_until("older conversation marked read", |cx| {
        cx.update(|_, cx| chat.read(cx).state.read_states[&pair].unread_count == 0)
    });
    h.accessible("Button", "Direct Messages, 0 unread");
    assert!(h.cx.debug_bounds(badge).is_none());
    assert_eq!(h.cx.debug_bounds(time).unwrap().right(), unread.right());
    assert!(h.cx.debug_bounds(oldest).is_none());
    rt.block_on(owner.request::<BanUser>(ModerateUserParams {
        user_id: other,
        reason: None,
    }))
    .unwrap();
    h.wait_until("peer banned", |cx| {
        cx.update(|_, cx| chat.read(cx).state.members[&other].banned)
    });
    h.accessible("Status", "is banned from this server.");
    h.accessible(
        "ListItem",
        &format!("RipcordUser #{other}, Banned, 0 unread"),
    );
    assert!(h.cx.debug_bounds(time).is_none());
    assert!(h.cx.debug_bounds("direct-unblock").is_none());
    assert!(!h.cx.update(|_, cx| input.read(cx).is_editable()));
}

#[test]
#[ignore = "needs a server; run by scripts/e2e.sh"]
fn direct_search_keyboard_limit_and_members_without_channels() {
    let server = OwnServer::with_owner("olive");
    let rt = tokio();
    let auth = Auth::new(&server.url());
    let mut tokens = register(&auth, &rt, "olive");
    let olive = rt
        .block_on(Client::connect(auth.clone(), &mut tokens))
        .unwrap();
    let peer = olive.state().me.id;
    rt.block_on(olive.request::<UpdateProfile>(UpdateProfileParams {
        name: Some("Olive".into()),
        bio: None,
        banner_color: None,
    }))
    .unwrap();
    for &channel_id in olive.state().channels.keys() {
        rt.block_on(olive.request::<DeleteChannel>(ChannelIdParams { channel_id }))
            .unwrap();
    }
    for i in 0..8 {
        register(&auth, &rt, &format!("friend{i}@example.org"));
    }
    let mut last = register(&auth, &rt, "friend8@example.org");
    let mut h = open_app();
    h.cx.simulate_accessibility_activation();
    h.cx.simulate_resize(gpui::size(gpui::px(820.), gpui::px(560.)));
    h.sign_in_at(&server.url(), "sam");
    let chat = h.chat_view();
    h.accessible("Label", "No conversations yet.");
    h.click("empty-new-message");
    // All nine share the default display name. The last jumps to the top on connecting.
    h.cx.simulate_input("RipcordUser");
    h.cx.simulate_keystrokes("down down down down down down down down");
    h.accessible("Status", "Offline, not selected. Result 9 of 9");
    let friend = rt.block_on(Client::connect(auth, &mut last)).unwrap();
    let id = friend.state().me.id;
    h.wait_until("last result online", |cx| {
        cx.update(|_, cx| chat.read(cx).state.members[&id].status == PresenceStatus::Online)
    });
    h.accessible(
        "Status",
        &format!("RipcordUser #{id}, Online, not selected. Result 1 of 9"),
    );
    h.cx.simulate_keystrokes("enter");
    assert!(h.cx.debug_bounds(format!("remove-{id}").leak()).is_some());
    h.accessible("Status", &format!("RipcordUser #{id}, Online, selected."));
    h.cx.simulate_keystrokes("backspace");
    drop(friend);
    h.wait_until("friend offline again", |cx| {
        cx.update(|_, cx| chat.read(cx).state.members[&id].status == PresenceStatus::Offline)
    });
    h.cx.simulate_input("absent");
    assert!(h.cx.debug_bounds("no-members").is_some());
    h.accessible("Status", "No matches");
    h.cx.dispatch_action(gpui_component::input::SelectAll);
    h.cx.simulate_input("LiV");
    assert!(
        h.cx.debug_bounds(format!("recipient-{peer}").leak())
            .is_some()
    );
    let remove: &'static str = format!("remove-{peer}").leak();
    h.cx.simulate_keystrokes("enter");
    assert!(h.cx.debug_bounds(remove).is_some());
    h.cx.simulate_keystrokes("backspace");
    assert!(h.cx.debug_bounds(remove).is_none());
    // Olive is the only online peer. Walk beyond the viewport and attempt a tenth.
    h.cx.simulate_keystrokes("enter");
    assert!(h.cx.debug_bounds(remove).is_some());
    for _ in 0..9 {
        h.cx.simulate_keystrokes("down enter");
    }
    h.accessible("Status", "9 of 9 selected. Limit reached");
    assert!(h.cx.update(|_, cx| chat.read(cx).state.directs.is_empty()));
    h.click("confirm-recipients");
    h.wait_until("exactly nine recipients", |cx| {
        cx.update(|_, cx| {
            let c = chat.read(cx);
            c.selected
                .and_then(|id| c.state.directs.get(&id))
                .is_some_and(|d| d.member_ids.len() == 10 && d.member_ids.contains(&peer))
        })
    });
    let (composer, mut expected) = h.cx.update(|window, cx| {
        let c = chat.read(cx);
        let group = &c.state.directs[&c.selected.unwrap()];
        let expected = group
            .member_ids
            .iter()
            .map(|&id| {
                let label = match c.state.members[&id].name.as_str() {
                    "RipcordUser" => format!("@RipcordUser #{id}"),
                    name => format!("@{name}"),
                };
                (label, id)
            })
            .collect::<Vec<_>>();
        let composer = c.composer.clone();
        let input = composer.read(cx).input.clone();
        input.update(cx, |i, cx| i.focus(window, cx));
        (composer, expected)
    });
    expected.sort();
    h.cx.simulate_input("@");
    assert_eq!(
        h.cx.update(|_, cx| composer.read(cx).completions()),
        expected
            .iter()
            .map(|(label, _)| label.clone())
            .collect::<Vec<_>>()
    );
    h.cx.simulate_keystrokes("up enter");
    let (label, id) = expected.last().unwrap();
    h.cx.update(|_, cx| {
        let c = composer.read(cx);
        assert_eq!(c.input.read(cx).value().trim(), label);
        assert_eq!(c.wire(cx), format!("<@{id}>"));
    });
    h.click("direct-details");
    h.accessible("List", "Conversation members");
    h.click("leave-group");
    h.click("confirm-leave");
    let state = olive.state();
    let role = state.roles.values().find(|r| r.is_default).unwrap();
    rt.block_on(olive.request::<UpdateRole>(UpdateRoleParams {
        role_id: role.id,
        name: role.name.clone(),
        color: role.color.clone(),
        permissions: vec![],
    }))
    .unwrap();
    h.wait_until("no channels, DMs or send permission", |cx| {
        cx.update(|_, cx| {
            let state = &chat.read(cx).state;
            state.directs.is_empty()
                && state.channels.is_empty()
                && !state.has_permission(Permission::SendMessages)
        })
    });
    h.click("server-members");
    h.cx.simulate_input("oli");
    assert!(
        h.cx.debug_bounds(format!("message-{peer}").leak())
            .is_none()
    );
    let block: &'static str = format!("block-{peer}").leak();
    h.click(block);
    h.accessible("AlertDialog", "Block Olive?");
    h.accessible("Label", "Existing groups won’t change.");
    h.press_enter();
    assert!(h.cx.update(|_, cx| chat.read(cx).state.blocked_user_ids.is_empty()));
    h.click(block);
    h.click("confirm-block");
    h.wait_until("blocked", |cx| {
        cx.update(|_, cx| chat.read(cx).state.blocked_user_ids.contains(&peer))
    });
    h.click("blocked-members");
    let tree: serde_json::Value = h
        .cx
        .update(|window, _| serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap());
    for (label, selected) in [("Blocked (1)", "True"), ("All members", "False")] {
        assert!(
            tree["nodes"].as_object().unwrap().values().any(|node| {
                let aria = &node["aria"];
                aria["label"] == label && aria["toggled"] == selected
            }),
            "expected {label} toggled={selected}"
        );
    }
    h.click(block);
    h.wait_until("empty blocked list", |cx| {
        cx.debug_bounds("no-members").is_some()
            && cx.update(|_, cx| chat.read(cx).state.blocked_user_ids.is_empty())
    });
}
