//! GPUI pumps messages for a hidden top-level window. A message-only window
//! would miss Explorer's TaskbarCreated broadcast after a shell restart.

use std::{cell::Cell, rc::Rc};

use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{
            COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, GetBitmapBits, GetSysColor, SetBitmapBits,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
                NIM_MODIFY, NIM_SETFOCUS, NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4,
                NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, RemoveWindowSubclass, SetWindowSubclass,
                Shell_NotifyIconGetRect, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DestroyWindow,
                GetCursorPos, GetIconInfo, HICON, HMENU, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR,
                LoadImageW, MF_GRAYED, MF_SEPARATOR, MF_STRING, PostMessageW,
                RegisterWindowMessageW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY,
                TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
                WM_NULL, WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
    core::{HSTRING, Owned, PCWSTR, w},
};

use super::{Action, Entry, Event};
use crate::media::capture::PickerPause;

const NOTIFY: u32 = WM_APP + 1;
const SHOW: u32 = WM_APP + 2;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

pub(super) struct Tray {
    state: Rc<State>,
    normal: Owned<HICON>,
    live: Option<Owned<HICON>>,
}

struct State {
    events: UnboundedSender<Event>,
    data: Cell<NOTIFYICONDATAW>,
    restart: u32,
    menu: Cell<Option<Popup>>,
}

struct Popup {
    handle: Owned<HMENU>,
    actions: Vec<Action>,
    _pause: Option<PickerPause>,
}

impl Tray {
    pub(super) fn new(events: UnboundedSender<Event>) -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(None).ok()?.into();
            // Resource 1 is the release or preview icon embedded by build.rs.
            let image = LoadImageW(
                Some(instance),
                PCWSTR(1 as _),
                IMAGE_ICON,
                32,
                32,
                LR_DEFAULTCOLOR,
            )
            .ok()?;
            let normal = Owned::new(HICON(image.0));
            let live = with_dot(*normal);
            let restart = RegisterWindowMessageW(w!("TaskbarCreated"));
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
            .ok()?;
            let mut data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                uCallbackMessage: NOTIFY,
                hIcon: *normal,
                ..Default::default()
            };
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let state = Rc::new(State {
                events,
                data: Cell::new(data),
                restart,
                menu: Cell::new(None),
            });
            if !SetWindowSubclass(hwnd, Some(callback), 1, Rc::as_ptr(&state) as usize).as_bool() {
                let _ = DestroyWindow(hwnd);
                return None;
            }
            add(data);
            Some(Self {
                state,
                normal,
                live,
            })
        }
    }

    pub(super) fn update(&mut self, live: bool, tip: &str) {
        let mut data = self.state.data.get();
        data.hIcon = if live {
            *self.live.as_deref().unwrap_or(&self.normal)
        } else {
            *self.normal
        };
        data.szTip.fill(0);
        let mut used = 0;
        for ch in tip.chars() {
            if used + ch.len_utf16() >= data.szTip.len() {
                break;
            }
            used += ch.encode_utf16(&mut data.szTip[used..]).len();
        }
        self.state.data.set(data);
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            add(data);
        }
    }

    pub(super) fn show(&mut self, entries: &[Entry], pause: Option<PickerPause>) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let menu = Owned::new(menu);
            let mut actions = Vec::new();
            for entry in entries {
                let flags = if entry.label.is_empty() {
                    MF_SEPARATOR
                } else if let Some(action) = &entry.action {
                    actions.push(action.clone());
                    MF_STRING
                } else {
                    MF_GRAYED
                };
                let label = HSTRING::from(entry.label.replace('&', "&&"));
                if AppendMenuW(*menu, flags, actions.len(), &label).is_err() {
                    return;
                }
            }
            // TrackPopupMenu pumps messages. Return the GPUI app borrow before
            // entering that loop, including when opening a second source menu.
            self.state.menu.set(Some(Popup {
                handle: menu,
                actions,
                _pause: pause,
            }));
            let hwnd = self.state.data.get().hWnd;
            if PostMessageW(Some(hwnd), SHOW, WPARAM(0), LPARAM(0)).is_err() {
                self.state.menu.take();
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let data = self.state.data.get();
        unsafe {
            let _ = RemoveWindowSubclass(data.hWnd, Some(callback), 1);
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            let _ = DestroyWindow(data.hWnd);
        }
    }
}

fn add(data: NOTIFYICONDATAW) {
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
    }
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    ptr: usize,
) -> LRESULT {
    // SAFETY: Tray keeps this allocation alive until it removes the subclass on
    // this thread. Copy out everything needed before Win32 can re-enter GPUI.
    let state = unsafe { &*(ptr as *const State) };
    match msg {
        NOTIFY => {
            if matches!(
                l.0 as u16 as u32,
                NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU
            ) {
                let _ = state.events.send(Event::Open);
            }
        }
        SHOW => {
            if let Some(menu) = state.menu.take() {
                let events = state.events.clone();
                let id = popup(state.data.get(), *menu.handle);
                if let Some(action) = id.checked_sub(1).and_then(|i| menu.actions.get(i)) {
                    let _ = events.send(Event::Choose(action.clone()));
                }
            }
        }
        WM_CLOSE => {} // Only Tray destroys this window.
        _ if msg != 0 && msg == state.restart => add(state.data.get()),
        _ => return unsafe { DefSubclassProc(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

fn popup(data: NOTIFYICONDATAW, menu: HMENU) -> usize {
    let icon = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: data.hWnd,
        uID: data.uID,
        ..Default::default()
    };
    unsafe {
        // Win+B activation need not be anywhere near the mouse pointer.
        let mut point = POINT::default();
        if let Ok(rect) = Shell_NotifyIconGetRect(&icon) {
            point.x = (rect.left + rect.right) / 2;
            point.y = rect.top;
        } else {
            let _ = GetCursorPos(&mut point);
        }
        let _ = SetForegroundWindow(data.hWnd);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            point.x,
            point.y,
            None,
            data.hWnd,
            None,
        )
        .0;
        let _ = PostMessageW(Some(data.hWnd), WM_NULL, WPARAM(0), LPARAM(0));
        if id == 0 {
            let _ = Shell_NotifyIconW(NIM_SETFOCUS, &data);
        }
        id as usize
    }
}

// GetIconInfo gives us private copies of the 32px icon's bitmaps. Paint an
// opaque system-colour dot and contrasting rim without losing the icon alpha.
fn with_dot(icon: HICON) -> Option<Owned<HICON>> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).ok()?;
        let _mask = Owned::new(info.hbmMask);
        let color = Owned::new(info.hbmColor);
        let mut pixels = [[[0u8; 4]; 32]; 32];
        let bytes = size_of_val(&pixels) as i32;
        if GetBitmapBits(*color, bytes, pixels.as_mut_ptr().cast()) != bytes {
            return None;
        }
        let bgra = |index| {
            let [r, g, b, _] = GetSysColor(index).to_le_bytes();
            [b, g, r, 255]
        };
        let dot = bgra(COLOR_HIGHLIGHT);
        let rim = bgra(COLOR_HIGHLIGHTTEXT);
        for (y, row) in pixels.iter_mut().enumerate() {
            for (x, pixel) in row.iter_mut().enumerate() {
                let distance = x.abs_diff(23).pow(2) + y.abs_diff(23).pow(2);
                if distance <= 8 * 8 {
                    *pixel = if distance <= 6 * 6 { dot } else { rim };
                }
            }
        }
        if SetBitmapBits(*color, bytes as u32, pixels.as_ptr().cast()) != bytes {
            return None;
        }
        Some(Owned::new(CreateIconIndirect(&info).ok()?))
    }
}
