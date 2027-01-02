//! AppKit status item. The Swift bridge copies the text and returns row indices;
//! the actions, including source identities, stay in Rust.

use std::{cell::RefCell, ffi::c_void, ptr::NonNull, rc::Rc};

use tokio::sync::mpsc::UnboundedSender;

use super::{Action, Entry, Event};
use crate::media::capture::PickerPause;

unsafe extern "C" {
    fn rc_tray_new(ctx: *const c_void, send: extern "C" fn(*const c_void, isize)) -> *mut c_void;
    fn rc_tray_update(handle: *mut c_void, live: bool, tip: *const u8, len: usize);
    fn rc_tray_add(handle: *mut c_void, label: *const u8, len: usize, enabled: bool);
    fn rc_tray_show(handle: *mut c_void);
    fn rc_tray_remove(handle: *mut c_void);
}

struct Callbacks {
    events: UnboundedSender<Event>,
    actions: RefCell<Vec<Option<Action>>>,
    pause: RefCell<Option<PickerPause>>,
}

pub(super) struct Tray {
    handle: NonNull<c_void>,
    callbacks: Rc<Callbacks>,
}

impl Tray {
    pub(super) fn new(events: UnboundedSender<Event>) -> Option<Self> {
        extern "C" fn send(ctx: *const c_void, row: isize) {
            // SAFETY: the Rc keeps the context at a stable address until Drop
            // disconnects the main-thread callbacks.
            let callbacks = unsafe { &*ctx.cast::<Callbacks>() };
            if row == -2 {
                callbacks.pause.take();
                return;
            }
            let event = if row == -1 {
                Event::Open
            } else if let Some(Some(action)) = callbacks.actions.borrow().get(row as usize) {
                Event::Choose(action.clone())
            } else {
                return;
            };
            let _ = callbacks.events.send(event);
        }

        let callbacks = Rc::new(Callbacks {
            events,
            actions: RefCell::default(),
            pause: RefCell::default(),
        });
        // SAFETY: Swift borrows the context for the lifetime of the status item.
        let handle = unsafe { rc_tray_new(Rc::as_ptr(&callbacks).cast(), send) };
        Some(Self {
            handle: NonNull::new(handle)?,
            callbacks,
        })
    }

    pub(super) fn update(&mut self, live: bool, tip: &str) {
        // SAFETY: Swift copies the UTF-8 bytes before returning.
        unsafe { rc_tray_update(self.handle.as_ptr(), live, tip.as_ptr(), tip.len()) };
    }

    pub(super) fn show(&mut self, entries: &[Entry], pause: Option<PickerPause>) {
        let handle = self.handle.as_ptr();
        for entry in entries {
            let label = &entry.label;
            // SAFETY: Swift copies the label into the pending menu immediately.
            unsafe { rc_tray_add(handle, label.as_ptr(), label.len(), entry.action.is_some()) };
        }
        *self.callbacks.actions.borrow_mut() = entries.iter().map(|e| e.action.clone()).collect();
        // SAFETY: the handle is live and the actions match this menu's rows.
        unsafe { rc_tray_show(handle) };
        self.callbacks.pause.replace(pause);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: release the retained Swift object once, before the context.
        unsafe { rc_tray_remove(self.handle.as_ptr()) };
    }
}
