//! Report inactivity for this connection. Keyboard and mouse input in a game
//! counts even when Ripcord is minimised, so never rely on window focus.

use std::{sync::Arc, time::Duration};

use ripcord_client::{
    Client, Status,
    protocol::{
        PresenceStatus,
        methods::{SetStatus, SetStatusParams},
    },
};

const IDLE_AFTER: Duration = Duration::from_secs(5 * 60);
const POLL: Duration = Duration::from_secs(2);
const RECHECK: Duration = Duration::from_secs(60);

/// Headless flows supply the system clock without reading the host's input.
pub struct FakeIdle(pub tokio::sync::watch::Receiver<Duration>);

impl gpui::Global for FakeIdle {}

pub(crate) fn start(client: &Arc<Client>, cx: &gpui::App) {
    let fake = cx.try_global::<FakeIdle>().map(|idle| idle.0.clone());
    if !cfg!(any(windows, target_os = "macos")) && fake.is_none() {
        return;
    }
    let client = Arc::downgrade(client);
    let clock = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            // New sockets start active, even after reconnecting while idle.
            let mut idle_on = None;
            let mut recheck_at = clock.now();
            loop {
                clock.timer(POLL).await;
                let Some(client) = client.upgrade() else {
                    break;
                };
                let generation = client.generation();
                if client.status() != Status::Connected {
                    continue;
                }
                let Some(status) = client.state().my_member().map(|m| m.status) else {
                    continue; // Restricted until the first password change.
                };
                let Some(elapsed) = fake.as_ref().map(|rx| *rx.borrow()).or_else(system_idle)
                else {
                    continue;
                };
                let idle = elapsed >= IDLE_AFTER;
                // Choosing Online clears *every* socket's flag. While another
                // active device masks ours, that reset may not emit an event.
                let recheck = idle && status == PresenceStatus::Online && clock.now() >= recheck_at;
                if idle == (idle_on == Some(generation)) && !recheck {
                    continue;
                }
                let status = if idle {
                    PresenceStatus::Away
                } else {
                    PresenceStatus::Online
                };
                let params = SetStatusParams { status, auto: true };
                // The response describes the whole account, not this socket.
                if client.request::<SetStatus>(params).await.is_ok() {
                    idle_on = idle.then_some(generation);
                    recheck_at = clock.now() + RECHECK;
                }
            }
        })
        .detach();
}

#[cfg(windows)]
fn system_idle() -> Option<Duration> {
    use windows::Win32::{
        System::SystemInformation::GetTickCount,
        UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    };
    let mut input = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: input is a writable, correctly sized LASTINPUTINFO. Both
    // timestamps are milliseconds since boot and wrap at 32 bits.
    unsafe {
        GetLastInputInfo(&mut input)
            .as_bool()
            .then(|| Duration::from_millis(GetTickCount().wrapping_sub(input.dwTime).into()))
    }
}

#[cfg(target_os = "macos")]
fn system_idle() -> Option<Duration> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state_id: i32, event_type: u32) -> f64;
    }
    const HID_SYSTEM_STATE: i32 = 1;
    const ANY_INPUT_EVENT: u32 = u32::MAX;
    // SAFETY: query only the elapsed time for all hardware input events.
    let seconds =
        unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, ANY_INPUT_EVENT) };
    Duration::try_from_secs_f64(seconds).ok()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_idle() -> Option<Duration> {
    None
}
