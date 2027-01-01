//! Local interactions use the same GPUI window as the live journeys. Only
//! the initial snapshot is supplied here; no server or audio device is needed.
use crate::{
    chat::ChatView,
    connect::Connected,
    settings::Page,
    store::Session,
    support::{Harness, open_app},
};
use gpui::{Entity, VisualTestContext};
use gpui_component::WindowExt as _;
use ripcord_client::{
    Client,
    protocol::{OWNER_ROLE_ID, PresenceStatus, Ready, TempFile},
};
use std::{sync::Arc, time::Duration};

fn snapshot() -> Ready {
    let mut members = vec![];
    for (i, name) in [
        "owner", "alex", "ben", "casey", "drew", "emily", "faye", "maya",
    ]
    .iter()
    .enumerate()
    {
        members.push(serde_json::json!({
            "id": i+1, "name": name, "roleIds": [if i==0 {OWNER_ROLE_ID} else {2}],
            "banned": false, "createdAt": 1, "status": if i==7 {"online"} else {"offline"}
        }));
    }
    serde_json::from_value(serde_json::json!({
        "protocolVersion": ripcord_client::protocol::PROTOCOL_VERSION,
        "server": {"id":"s", "name":"Server", "version":"1", "hasPassword":false, "allowNewUsers":true},
        "me": {"id":8, "identity":"maya", "mustChangePassword":false, "totpEnabled":false},
        "members": members, "directs": [],
        "roles": [
            {"id":OWNER_ROLE_ID,"name":"Owner","isDefault":false,"isPersistent":true,"color":"","permissions":[]},
            {"id":2,"name":"Member","isDefault":true,"isPersistent":true,"color":"","permissions":["SEND_MESSAGES","UPLOAD_FILES"]}
        ],
        "channels": [
            {"id":1,"name":"general","kind":"text","position":0,"private":false},
            {"id":2,"name":"other","kind":"text","position":1,"private":false},
            {"id":3,"name":"voice","kind":"voice","position":2,"private":false}
        ]
    })).unwrap()
}

impl Harness {
    fn show(&mut self, ready: Ready) -> Entity<ChatView> {
        self.connect_view();
        // A saved login normally creates this before panel and voice preferences are written.
        std::fs::create_dir_all(&self._dir.0).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _enter = runtime.enter();
        let client = Arc::new(Client::for_snapshot(ready));
        let connected = Connected {
            session: Session::new(None, "https://test.invalid".into()),
            saved_tokens: client.tokens(),
            client,
        };
        self.cx.update(|w, cx| {
            self.app
                .update(cx, |app, cx| app.show_chat(connected, w, cx))
        });
        self.chat_view()
    }
}

fn pending(n: usize) -> TempFile {
    TempFile {
        id: n.to_string(),
        original_name: format!("notes{n}.txt"),
        size: 1,
        md5: String::new(),
        extension: ".txt".into(),
    }
}

#[test]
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
    let mut ready = snapshot();
    ready.members.truncate(3);
    ready.me.id = 3;
    ready.members[2].status = PresenceStatus::Online;
    ready.members[1].status = PresenceStatus::Online;
    ready.members[1].bio = Some("A tall profile\n".repeat(10));
    let peer = ready.members[1].id;
    let chat = h.show(ready);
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
}

#[test]
fn zoomed_chat_keeps_titles_and_keyboard_suggestions_visible() {
    use gpui::{px, size};
    let mut h = open_app();
    h.use_windows_frame();
    h.cx.update(|_, cx| crate::apply_zoom(150, cx));
    let chat = h.show(snapshot());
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
    h.cx.update(|w, cx| {
        composer.update(cx, |c, cx| c.insert("\na\nb\nc\nd\ne\nf\ng", w, cx));
        chat.update(cx, |c, cx| {
            c.draft.pending.push(pending(0));
            cx.notify()
        });
    });
    h.cx.run_until_parked();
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
    let presence = |cx: &mut VisualTestContext, status| {
        cx.update(|_, cx| {
            chat.update(cx, |c, cx| {
                Arc::make_mut(&mut c.state)
                    .members
                    .get_mut(&owner)
                    .unwrap()
                    .status = status;
                cx.notify();
            })
        });
        cx.run_until_parked();
    };
    presence(h.cx, PresenceStatus::Online);
    assert!(h.cx.debug_bounds("profile-message").is_some());
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("profile-message").is_none());
    presence(h.cx, PresenceStatus::Offline);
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
fn resizing_navigation_preserves_chat_space_and_survives_relaunch() {
    use gpui::{MouseButton, point, px, size};
    let mut h = open_app();
    let mut ready = snapshot();
    // Overflow the rail, but keep the top member mounted after a page click.
    ready.members.retain(|m| m.id == ready.me.id || m.id <= 2);
    h.show(ready.clone());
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
    h.cx.simulate_accessibility_activation();
    h.accessible("Button", "New message");
    h.accessible("Button", "Server members");
    h.accessible("Button", "Hide members");
    h.accessible("Splitter", "Resize channel sidebar");
    h.accessible("Splitter", "Resize members");
    h.cx.update(|window, cx| window.blur(cx));
    h.tab_to(|label| label == "Resize channel sidebar");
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
    drag(&mut h, 978., 900.);
    layout(&mut h, 1200., 352., 548.);
    h.click("open-settings");
    h.accessible("Splitter", "Resize settings sidebar");
    let settings_width =
        |h: &mut Harness| h.cx.debug_bounds("settings-sidebar").unwrap().size.width;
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
    relaunched.show(ready);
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

#[cfg(debug_assertions)]
#[test]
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
    h.click("sample-device");
    h.cx.simulate_keystrokes("down down enter");
    h.accessible("Button", "Speakers: Headphones");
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

    let chat = h.show(snapshot());
    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone().unwrap());
    let name = h.cx.update(|_, cx| settings.read(cx).inputs.name.clone());
    h.cx.update(|w, cx| name.update(cx, |input, cx| input.set_value("Draft", w, cx)));
    h.click("page-Component library");
    assert!(h.cx.debug_bounds("settings-sidebar").is_some());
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
fn zoom_preview_leaves_settings_unchanged_and_can_be_cancelled_in_a_small_window() {
    use gpui::{px, size};

    let mut h = open_app();
    h.show(snapshot());
    h.cx.simulate_resize(size(px(1000.), px(700.)));
    h.click("open-settings");
    h.click("page-Appearance");
    let height = h.cx.debug_bounds("page-Appearance").unwrap().size.height;
    assert_eq!(
        h.cx.debug_bounds("preview-avatar").unwrap().size.width,
        px(40.)
    );
    h.click("show-avatars");
    h.click("zoom-150");
    assert_eq!(
        h.cx.debug_bounds("preview-initial").unwrap().size.width,
        px(60.)
    );
    assert_eq!(
        h.cx.debug_bounds("page-Appearance").unwrap().size.height,
        height
    );
    assert!(h.cx.debug_bounds("draft-Appearance").is_some());
    h.cx.simulate_resize(size(px(640.), px(480.)));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("apply-preview").unwrap().bottom() <= px(480.));
    h.click("cancel-preview");
    assert!(h.cx.debug_bounds("apply-preview").is_none());
    assert_eq!(
        h.cx.debug_bounds("preview-avatar").unwrap().size.width,
        px(40.)
    );
}

#[test]
fn profile_save_bar_keeps_the_focused_field_in_view() {
    use gpui::{px, size};

    let mut h = open_app();
    h.use_windows_frame();
    h.cx.update(|_, cx| crate::apply_zoom(150, cx));
    let chat = h.show(snapshot());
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
fn settings_protect_hidden_channel_and_profile_drafts() {
    let mut h = open_app();
    let mut ready = snapshot();
    ready.me.id = 1;
    let chat = h.show(ready);
    h.cx.update(|window, cx| chat.update(cx, |chat, cx| chat.open_settings(window, cx)));
    h.cx.run_until_parked();
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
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
    h.click("page-Channels");
    h.click("page-My account");
    assert_eq!(h.cx.update(|_, cx| name.read(cx).value()), "Draft");
    let cancel = h.cx.debug_bounds("cancel-profile").unwrap().center();
    h.cx.simulate_click(cancel, Default::default());
    h.cx.run_until_parked();
    assert_eq!(
        h.cx.update(|_, cx| name.read(cx).value().to_string()),
        saved_name
    );

    // Moving between the two seeded text channels preserves each draft.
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
    h.click("page-Channels");
    h.click("admin-channel-1");
    let topic =
        h.cx.update(|_, cx| settings.read(cx).inputs.channel_topic.clone());
    let original = h.cx.update(|_, cx| topic.read(cx).value());
    h.cx.update(|w, cx| topic.update(cx, |i, cx| i.set_value("Plans", w, cx)));
    h.cx.run_until_parked();
    // The compact editor and save bar leave only part of the next row visible.
    scroll(h.cx, "admin-channel-1", -3.);
    h.click("admin-channel-2");
    assert!(h.cx.debug_bounds("draft-channel-1").is_some());
    assert_eq!(h.cx.update(|_, cx| settings.read(cx).channel), Some(2));
    assert_ne!(h.cx.update(|_, cx| topic.read(cx).value()), "Plans");
    // Back also protects drafts in collapsed rows on other pages. The
    // sidebar marks the page with the draft, and the warning leads to it.
    h.click("page-Roles");
    assert!(h.cx.debug_bounds("draft-Channels").is_some());
    assert!(h.cx.debug_bounds("draft-Roles").is_none());
    h.click("back-to-chat");
    assert!(h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    h.click("back-to-chat");
    h.tab_to(|label| label == "Review Channels");
    h.press_enter();
    assert!(!h.cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(h.cx.update(|_, cx| settings.read(cx).page), Page::Channels);
    h.click("page-Channels");
    // The compact editor brought the second channel to the top of the list.
    scroll(h.cx, "admin-channel-2", 10.);
    h.click("admin-channel-1");
    assert!(h.cx.debug_bounds("draft-channel-1").is_none());
    assert_eq!(h.cx.update(|_, cx| topic.read(cx).value()), "Plans");
    h.click("cancel-edit");
    assert_eq!(h.cx.update(|_, cx| topic.read(cx).value()), original);
    h.click("admin-channel-1");
    assert!(h.cx.debug_bounds("save-edit").is_none());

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
    h.click("back-to-chat");
    h.cx.simulate_keystrokes("tab enter");
    h.cx.run_until_parked();
    assert!(h.cx.update(|_, cx| chat.read(cx).settings.is_none()));
    assert_eq!(
        h.cx.update(|_, cx| chat.read(cx).state.my_member().unwrap().name.clone()),
        saved_name
    );
}

#[test]
fn upload_scrollbar_leaves_remove_buttons_clickable_at_small_zoom() {
    let mut h = open_app();
    h.cx.update(|_, cx| crate::apply_zoom(80, cx));
    let chat = h.show(snapshot());
    h.cx.update(|_, cx| {
        chat.update(cx, |c, cx| {
            c.draft.pending = (0..4).map(pending).collect();
            cx.notify();
        })
    });
    h.click("remove-pending-1");
    assert_eq!(
        h.cx.update(|_, cx| chat
            .read(cx)
            .draft
            .pending
            .iter()
            .map(|f| f.id.clone())
            .collect::<Vec<_>>()),
        ["0", "2", "3"]
    );
    let missing = h._dir.0.join("missing.txt");
    h.cx.update(|w, cx| chat.update(cx, |c, cx| c.attach(missing, w, cx)));
    h.wait_until("failed attachment", |cx| {
        cx.debug_bounds("dismiss-upload-0").is_some()
    });
    h.click("dismiss-upload-0");
    assert!(h.cx.debug_bounds("dismiss-upload-0").is_none());
}

#[test]
fn voice_processing_is_live_but_shortcuts_need_a_valid_save() {
    let mut h = open_app();
    let chat = h.show(snapshot());
    h.cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(760.)));
    h.click("open-settings");
    let settings = h.cx.update(|_, cx| chat.read(cx).settings.clone()).unwrap();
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
            crate::voice::Prefs::load(&h._dir.0).advanced_noise_suppression,
            enabled
        );
    };
    toggle_suppression(h.cx, true);
    if crate::media::ptt::SUPPORTED {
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
        let saved = crate::voice::Prefs::load(&h._dir.0);
        assert_eq!(saved.push_to_talk.as_deref(), Some("Control+Shift+KeyV"));
        assert_eq!(saved.push_to_mute.as_deref(), Some("F14"));
        assert_eq!(saved.push_release_delay_ms, 125);
        click(h.cx, "clear-talk");
        delay(h.cx, "0");
        click(h.cx, "save-voice-keys");
        let saved = crate::voice::Prefs::load(&h._dir.0);
        assert_eq!(saved.push_to_talk, None);
        assert_eq!(saved.push_to_mute.as_deref(), Some("F14"));
        assert_eq!(saved.push_release_delay_ms, 0);
        assert!(saved.advanced_noise_suppression);
    }
    toggle_suppression(h.cx, false);
}

#[test]
fn direct_search_limits_keyboard_selection_to_nine_recipients() {
    let mut h = open_app();
    let mut ready = snapshot();
    ready.channels.clear();
    ready.members.retain(|m| m.id == ready.me.id);
    let peer = 10;
    for id in peer..peer + 10 {
        let mut friend = ready.members[0].clone();
        friend.id = id;
        friend.name = if id == peer { "Olive" } else { "RipcordUser" }.into();
        if id != peer {
            friend.status = PresenceStatus::Offline;
        }
        ready.members.push(friend);
    }
    let chat = h.show(ready);
    h.cx.simulate_accessibility_activation();
    h.cx.simulate_resize(gpui::size(gpui::px(820.), gpui::px(560.)));
    h.accessible("Label", "No conversations yet.");
    h.click("empty-new-message");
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
}
