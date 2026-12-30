//! Drives the real app for the c3 measurements and screenshots: signs in
//! with a password, opens the chat window at a given size, joins a voice
//! channel, and then shares a window, watches someone, or opens a screen to
//! capture. The session logs fps (and memory on macOS) every 2 s (`ripcord_desktop::stats`).
//! Not part of the app.
//!
//! ```text
//! voice_bench --url https://chat.example.org --identity vera --password pw [--name Vera] \
//!   [--channel "General Voice"] [--size 1280x820] [--share-source "Exact picker label" | --share-window MAC_ID] \
//!   [--share-audio system|"App name (pid)"] [--preset 1080p60] [--camera] [--watch [camera|all]] \
//!   [--output DEVICE] [--settings voice|invites|server] [--picker] \
//!   [--confirm-delete NAME] [--no-voice]
//! ```
//! For a new account set RIPCORD_BENCH_INVITE to an invite or Owner code.
//! `--preset` accepts the picker's exact resolution and rate, e.g. `720p120` or `1440p60`.

use std::{collections::HashMap, time::Duration};

use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;
use livekit::prelude::TrackSource;
use ripcord_client::{
    Auth,
    protocol::{
        http::{LoginMode, LoginRequest, LoginResponse},
        methods::{UpdateProfile, UpdateProfileParams},
    },
};
use ripcord_desktop::{
    app::{RipcordApp, Screen},
    chat::Action,
    media::{self, ShareSound, ShareSource},
    settings::Page,
};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let mut args: HashMap<String, String> = HashMap::new();
    let mut argv = std::env::args().skip(1).peekable();
    while let Some(key) = argv.next() {
        let key = key.trim_start_matches("--").to_string();
        let value = match argv.peek() {
            Some(next) if !next.starts_with("--") => argv.next().unwrap(),
            _ => String::new(),
        };
        args.insert(key, value);
    }
    let get = |k: &str| args.get(k).cloned();
    let url = get("url").expect("--url");
    let identity = get("identity").expect("--identity");
    let password = get("password").expect("--password");
    let channel = (!args.contains_key("no-voice"))
        .then(|| get("channel").unwrap_or_else(|| "General Voice".into()));
    let (width, height) = get("size")
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
        })
        .unwrap_or((1280., 820.));
    let preset = get("preset").map_or(media::P1080_60, |name| {
        media::Preset::screen(&name).unwrap_or_else(|| panic!("unsupported --preset: {name}"))
    });
    let listing = (args.contains_key("share-source")
        || args.contains_key("share-audio")
        || (cfg!(target_os = "macos") && args.contains_key("share-window")))
    .then(|| media::capture::list_sources().expect("could not open the capture picker"));
    let sound = match get("share-audio").as_deref() {
        None => ShareSound::Off,
        Some("system") => ShareSound::System,
        Some(label) => {
            let mut matches = listing
                .as_ref()
                .unwrap()
                .apps
                .iter()
                .filter(|(_, name)| name == label);
            let (id, _) = matches.next().expect("no exact audio app match");
            assert!(matches.next().is_none(), "ambiguous audio app");
            ShareSound::App(*id)
        }
    };
    let share = match (get("share-source"), get("share-window")) {
        (Some(label), None) => {
            // Keep the token so a later window with the same title can't replace it.
            let mut matches = listing
                .unwrap()
                .pictures
                .into_iter()
                .filter(|s| s.name == label);
            let item = matches.next().expect("no exact picker label match");
            assert!(matches.next().is_none(), "ambiguous picker label");
            Some(item.source)
        }
        (None, Some(id)) if !cfg!(windows) => {
            let id = id.parse().expect("a window id");
            #[cfg(target_os = "macos")]
            let id = {
                unsafe extern "C" {
                    fn rc_window_token(window_id: u32) -> u32;
                }
                // SAFETY: the lookup takes a CGWindowID by value and returns zero on a miss.
                let token = unsafe { rc_window_token(id) };
                assert_ne!(token, 0, "no matching window in the capture picker");
                token
            };
            Some(ShareSource::Window(id))
        }
        (None, None) => None,
        _ => panic!("use --share-source with one exact picker label"),
    };
    let camera = args.contains_key("camera");
    let watch = get("watch");
    let name = get("name");
    let page = get("settings").map(|p| match p.as_str() {
        "voice" => Page::Voice,
        "invites" => Page::Invites,
        "server" => Page::Server,
        _ => Page::Account,
    });
    let picker = args.contains_key("picker");
    let invite = std::env::var("RIPCORD_BENCH_INVITE").ok();
    let confirm_delete = get("confirm-delete");

    // Sign in before the window opens, so the app resumes the session.
    let dir = std::env::temp_dir().join(format!("ripcord-voice-bench-{identity}"));
    let _ = std::fs::remove_dir_all(&dir);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let auth = Auth::new(&url);
    let tokens = rt
        .block_on(auth.login(&LoginRequest {
            identity: identity.clone(),
            password,
            mode: invite.as_ref().map(|_| LoginMode::Register),
            invite,
            ..Default::default()
        }))
        .expect("signing in");
    let LoginResponse::Ok(tokens) = tokens else {
        panic!("signing in needs no second factor");
    };
    if let Some(name) = name {
        rt.block_on(async {
            let (conn, _, _) = auth.connect(&tokens.token).await?;
            conn.request::<UpdateProfile>(UpdateProfileParams {
                name: Some(name),
                ..Default::default()
            })
            .await
        })
        .expect("setting the name");
    }
    drop(rt);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("voice.json"),
        serde_json::json!({ "output": get("output"), "sharePreset": preset }).to_string(),
    )
    .unwrap();
    gpui_platform::application()
        .with_assets(ripcord_desktop::Assets)
        .run(move |cx| {
            ripcord_desktop::init(cx);
            let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title(&format!("Ripcord bench {identity}"));
                    let view = cx.new(|cx| RipcordApp::temporary(dir, url, tokens, window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                },
            );
            cx.activate(true);
            // Each step runs once, when what it needs is there.
            let mut done = [false; 6];
            cx.spawn(async move |cx| {
                let handle = opened.await.expect("opening the window");
                let app = handle
                    .update(cx, |root, _, _| {
                        root.view().clone().downcast::<RipcordApp>().unwrap()
                    })
                    .unwrap();
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    // Not `handle.update`, which would lease the root that
                    // dialogs open on.
                    let alive = cx.update_window(handle.into(), |_, window, cx| {
                        let Screen::Chat(chat) = &app.read(cx).screen else {
                            return;
                        };
                        let chat = chat.clone();
                        let voice = chat.read(cx).voice.clone();
                        let state = chat.read(cx).state.clone();
                        let user = |name: &str| {
                            state
                                .members
                                .values()
                                .find(|m| m.name == name)
                                .map(|m| m.id)
                        };
                        if let (Some(name), false) = (&channel, done[1]) {
                            let id = state
                                .visible_channels()
                                .into_iter()
                                .find(|c| &c.name == name)
                                .map(|c| c.id);
                            if let Some(id) = id {
                                done[1] = true;
                                voice.update(cx, |v, cx| v.join(id, window, cx));
                            }
                        }
                        let in_voice = voice.read(cx).session.is_some();
                        if let (Some(source), true, false) = (share, in_voice, done[2]) {
                            done[2] = true;
                            voice.update(cx, |v, cx| v.share(source, sound, cx));
                        }
                        if camera && in_voice && !done[0] {
                            done[0] = true;
                            voice.update(cx, |v, cx| v.set_camera(true, cx));
                        }
                        if let (Some(mode), true) = (watch.as_deref(), in_voice) {
                            let source = if mode == "camera" {
                                TrackSource::Camera
                            } else {
                                TrackSource::Screenshare
                            };
                            let videos = voice.read(cx).read(|s| s.videos.clone()).unwrap();
                            for video in videos {
                                if mode != "all" && video.source != source {
                                    continue;
                                }
                                if let Some(user) =
                                    ripcord_desktop::voice::user_id_of(&video.identity)
                                {
                                    voice.update(cx, |v, cx| v.watch(user, video.source, true, cx));
                                }
                                if mode != "all" {
                                    break;
                                }
                            }
                        }
                        if let (Some(page), false) = (page, done[3]) {
                            done[3] = true;
                            chat.update(cx, |c, cx| c.open_settings(window, cx));
                            if let Some(settings) = chat.read(cx).settings.clone() {
                                settings.update(cx, |s, cx| s.open(page, window, cx));
                            }
                        }
                        if picker && in_voice && !done[4] {
                            done[4] = true;
                            voice.update(cx, |v, cx| v.open_share_picker(window, cx));
                        }
                        if let (Some(name), true, false) =
                            (&confirm_delete, state.is_owner(), done[5])
                            && let Some(id) = user(name)
                        {
                            done[5] = true;
                            chat.update(cx, |c, cx| {
                                c.open_management(id, window, cx);
                                c.confirm_moderation(
                                    id,
                                    Action::Delete,
                                    None,
                                    String::new(),
                                    window,
                                    cx,
                                )
                            });
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();
        });
}
