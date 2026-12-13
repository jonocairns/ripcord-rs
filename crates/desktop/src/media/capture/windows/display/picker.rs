use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result, ensure};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::Capture::{GraphicsCaptureItem, GraphicsCaptureSession},
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
        },
        System::{
            Com::CoIncrementMTAUsage,
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
            WinRT::Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GWL_EXSTYLE, GetShellWindow, GetWindowLongW, GetWindowThreadProcessId,
            IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, factory},
};

use super::{ShareSource, Source};

pub(super) struct Target {
    pub item: GraphicsCaptureItem,
    closed: Arc<AtomicBool>,
    closed_token: i64,
    // An open process handle keeps Windows from recycling the PID passed to
    // process-loopback audio, even if the window closes on the startup path.
    owner: Option<(u32, OwnedHandle)>,
}

impl Target {
    pub fn check_open(&self) -> Result<()> {
        ensure!(!self.closed.load(Ordering::Acquire), "Shared source closed");
        Ok(())
    }

    pub fn pid(&self) -> Option<u32> {
        self.owner.as_ref().map(|(pid, _)| *pid)
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = self.item.RemoveClosed(self.closed_token);
    }
}

struct Picker {
    last: u32,
    entries: Vec<(ShareSource, Arc<Target>)>,
}

static PICKER: Mutex<Picker> = Mutex::new(Picker {
    last: 0,
    entries: Vec::new(),
});

pub(super) fn lookup(source: ShareSource) -> Option<Arc<Target>> {
    PICKER
        .lock()
        .ok()?
        .entries
        .iter()
        .find(|(key, _)| *key == source)
        .map(|(_, target)| target.clone())
}

unsafe extern "system" fn monitor(handle: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // EnumDisplayMonitors is synchronous; the enumeration owns this vector.
    unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) }.push(handle);
    true.into()
}

unsafe extern "system" fn window(handle: HWND, data: LPARAM) -> BOOL {
    // Same lifetime as the synchronous EnumWindows call below.
    unsafe { &mut *(data.0 as *mut Vec<HWND>) }.push(handle);
    true.into()
}

fn window_target(
    interop: &IGraphicsCaptureItemInterop,
    hwnd: HWND,
) -> Option<(GraphicsCaptureItem, u32, OwnedHandle)> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0
            || pid == std::process::id()
            || hwnd == GetShellWindow()
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
            || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
        {
            return None;
        }
        let mut cloaked = 0u32;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .ok()?;
        if cloaked != 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let owner = OwnedHandle::from_raw_handle(handle.0);
        let item = interop.CreateForWindow(hwnd).ok()?;
        let mut current = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut current));
        (pid == current).then_some((item, pid, owner))
    }
}

pub(super) fn enumerate() -> Result<Vec<Source>> {
    // Picker objects outlive the blocking pool thread's RoUninitialize. Keep
    // one process-wide MTA reference for the process-wide picker.
    static MTA: OnceLock<windows::core::Result<()>> = OnceLock::new();
    MTA.get_or_init(|| unsafe { CoIncrementMTAUsage() }.map(|_| ()))
        .clone()?;
    ensure!(
        GraphicsCaptureSession::IsSupported()?,
        "Windows Graphics Capture is unavailable"
    );
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    let mut monitors = Vec::<HMONITOR>::new();
    let mut windows = Vec::<HWND>::new();
    unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(monitor),
            LPARAM((&raw mut monitors) as isize),
        )
        .ok()?;
        EnumWindows(Some(window), LPARAM((&raw mut windows) as isize))?;
    }
    let displays = monitors.into_iter().filter_map(|m| unsafe {
        interop
            .CreateForMonitor::<GraphicsCaptureItem>(m)
            .ok()
            .map(|item| (item, None))
    });
    let windows = windows.into_iter().filter_map(|hwnd| {
        window_target(&interop, hwnd).map(|(item, pid, owner)| (item, Some((pid, owner))))
    });

    let mut picker = PICKER.lock().unwrap();
    picker.entries.clear();
    let mut sources = Vec::new();
    for (item, owner) in displays.chain(windows) {
        let Ok(size) = item.Size() else { continue };
        let name = if owner.is_none() {
            format!(
                "Screen {} ({}×{})",
                sources.len() + 1,
                size.Width,
                size.Height
            )
        } else {
            let Ok(name) = item.DisplayName() else {
                continue;
            };
            if name.is_empty() || size.Width < 64 || size.Height < 64 {
                continue;
            }
            name.to_string_lossy()
        };
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        // Observe closure even between opening the picker and starting a share.
        let Ok(closed_token) = item.Closed(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::Release);
            Ok(())
        })) else {
            continue;
        };
        picker.last = picker
            .last
            .checked_add(1)
            .context("Picker tokens exhausted")?;
        let source = if owner.is_some() {
            ShareSource::Window(picker.last)
        } else {
            ShareSource::Display(picker.last)
        };
        picker.entries.push((
            source,
            Arc::new(Target {
                item,
                closed,
                closed_token,
                owner,
            }),
        ));
        sources.push(Source { source, name });
    }
    ensure!(!sources.is_empty(), "No accessible Windows capture sources");
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an interactive Windows desktop with a capturable monitor"]
    fn refreshing_the_picker_expires_old_tokens_without_retargeting_a_running_share() {
        let _apartment = super::super::Apartment::enter().unwrap();
        let old = enumerate().unwrap()[0].source;
        let ShareSource::Display(id) = old else {
            panic!("missing display")
        };
        let running = lookup(old).unwrap();
        assert!(lookup(ShareSource::Window(id)).is_none());
        assert!(!enumerate().unwrap().is_empty());
        assert!(lookup(old).is_none());
        assert!(running.item.Size().unwrap().Width > 0);
    }
}
