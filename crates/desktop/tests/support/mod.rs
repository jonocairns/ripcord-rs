//! Real Ripcord windows shared by the local view tests and live journeys.
mod vault;

use super::desktop;
use desktop::{
    app::{RipcordApp, Screen, WindowsFrame},
    chat::ChatView,
    connect::ConnectView,
    store::{Store, Vault},
};
use gpui::{AppContext as _, Entity, TestAppContext, TestDispatcher, VisualTestContext};
use gpui_component::Root;
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
pub use vault::TestVault;

pub const WAIT: Duration = Duration::from_secs(15);

pub struct Harness {
    pub cx: &'static mut VisualTestContext,
    pub app: Entity<RipcordApp>,
    pub _dir: Arc<TempDir>,
    pub vault: Arc<TestVault>,
}

pub struct TempDir(pub PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Opens the app in a test window with an empty session dir.
pub fn open_app() -> Harness {
    // Library tests can open windows concurrently, even in the same clock tick.
    let dir =
        TempDir(std::env::temp_dir().join(format!("ripcord-desktop-{}", uuid::Uuid::new_v4())));
    open_app_in(Arc::new(dir), Arc::new(TestVault::default()))
}

/// Opens the app on the session saved in `dir`, as a relaunch does. The
/// network runs on real threads, so the test scheduler may park while it
/// waits.
pub fn open_app_in(dir: Arc<TempDir>, vault: Arc<TestVault>) -> Harness {
    let dispatcher = TestDispatcher::new(0);
    dispatcher.allow_parking();
    let cx = Box::leak(Box::new(TestAppContext::build(dispatcher, None)));
    cx.update(desktop::init);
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
    pub fn relaunch(&self) -> Self {
        open_app_in(self._dir.clone(), self.vault.clone())
    }

    pub fn use_windows_frame(&mut self) {
        self.cx.update(|window, cx| {
            let frame = cx.new(|_| WindowsFrame(self.app.clone()));
            window.replace_root(cx, |window, cx| Root::new(frame, window, cx));
        });
    }

    pub fn accessible(&mut self, role: &str, expected: &str) -> usize {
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

    pub fn click(&mut self, selector: &'static str) {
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

    pub fn shows_hand(&mut self, selector: &'static str) -> bool {
        let at = self.cx.debug_bounds(selector).unwrap().center();
        self.cx.simulate_mouse_move(at, None, Default::default());
        self.cx.cx.read(|app| {
            app.debug_state()["windows"][0]["cursor_style"]
                == serde_json::json!(gpui::CursorStyle::PointingHand)
        })
    }

    pub fn tab_to(&mut self, matches: impl Fn(&str) -> bool) {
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

    pub fn press_enter(&mut self) {
        // simulate_keystrokes only sends key-down. Buttons activate on release.
        self.cx.simulate_keystrokes("enter");
        self.cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        self.cx.run_until_parked();
    }

    /// Runs the app until `done` holds, letting network results arrive.
    pub fn wait_until(&mut self, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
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

    pub fn connect_view(&mut self) -> Entity<ConnectView> {
        let app = self.app.clone();
        self.wait_until("the sign-in screen", |cx| {
            cx.update(|_, cx| matches!(app.read(cx).screen, Screen::Connect(_)))
        });
        self.cx.update(|_, cx| match &app.read(cx).screen {
            Screen::Connect(view) => view.clone(),
            _ => unreachable!(),
        })
    }

    pub fn chat_view(&mut self) -> Entity<ChatView> {
        let app = self.app.clone();
        self.wait_until("the chat screen", |cx| {
            cx.update(|_, cx| matches!(app.read(cx).screen, Screen::Chat(_)))
        });
        self.cx.update(|_, cx| match &app.read(cx).screen {
            Screen::Chat(view) => view.clone(),
            _ => unreachable!(),
        })
    }
}
