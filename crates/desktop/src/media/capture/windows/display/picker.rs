use std::{
    collections::HashMap,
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
        Foundation::{ERROR_NO_MORE_FILES, HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
        },
        System::{
            Com::CoIncrementMTAUsage,
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
            WinRT::Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GWL_EXSTYLE, GetShellWindow, GetWindowLongW, GetWindowThreadProcessId,
            IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, HRESULT, Owned, factory},
};

use super::{ShareSource, Source, Sources};

pub(in super::super) struct Target {
    pub item: GraphicsCaptureItem,
    closed: Arc<AtomicBool>,
    closed_token: i64,
}

impl Target {
    pub fn check_open(&self) -> Result<()> {
        ensure!(!self.closed.load(Ordering::Acquire), "Shared source closed");
        Ok(())
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = self.item.RemoveClosed(self.closed_token);
    }
}

// Pin each process across picker refreshes and WASAPI startup. A PID must
// never be recycled between selection and opening loopback.
pub(in super::super) struct AudioApp {
    pub pid: u32,
    _process: OwnedHandle,
}

struct Picker {
    last: u32,
    entries: Vec<(ShareSource, Arc<Target>)>,
    apps: Vec<(u32, Arc<AudioApp>)>,
}

static PICKER: Mutex<Picker> = Mutex::new(Picker {
    last: 0,
    entries: Vec::new(),
    apps: Vec::new(),
});

pub(in super::super) fn lookup_app(token: u32) -> Result<Arc<AudioApp>> {
    PICKER
        .lock()
        .ok()
        .context("Could not read the audio selection")?
        .apps
        .iter()
        .find(|(id, _)| *id == token)
        .map(|(_, app)| app.clone())
        .context("That audio app has expired. Choose it again.")
}

pub(in super::super) fn lookup(source: ShareSource) -> Option<Arc<Target>> {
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

fn window_owner(hwnd: HWND) -> Option<(u32, OwnedHandle)> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0
            || pid == std::process::id()
            || hwnd == GetShellWindow()
            || !IsWindowVisible(hwnd).as_bool()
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
        let mut current = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut current));
        (pid == current).then_some((pid, owner))
    }
}

// WASAPI includes descendants. The desktop shell would expose unrelated
// applications, and a launcher above Ripcord would send the call back to itself.
fn exclude_launchers(parents: &mut HashMap<u32, u32>, mut pid: u32, shells: &[u32]) {
    while let Some(parent) = parents.remove(&pid) {
        pid = parent;
    }
    for shell in shells {
        parents.remove(shell);
    }
}

fn audio_candidates() -> Result<HashMap<u32, String>> {
    let mut parents = HashMap::new();
    let mut names = HashMap::new();
    let mut shells = Vec::new();
    let mut shell = 0;
    unsafe {
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut shell));
        ensure!(shell != 0, "Could not identify the desktop shell");
        shells.push(shell);
        let snapshot = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        Process32FirstW(*snapshot, &mut entry)?;
        loop {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            // Explorer can host folder windows in a separate process.
            let exe = entry.szExeFile.split(|c| *c == 0).next().unwrap();
            let name = String::from_utf16_lossy(exe);
            if name.eq_ignore_ascii_case("explorer.exe") {
                shells.push(entry.th32ProcessID);
            }
            names.insert(entry.th32ProcessID, name);
            if let Err(error) = Process32NextW(*snapshot, &mut entry) {
                ensure!(
                    error.code() == HRESULT::from_win32(ERROR_NO_MORE_FILES.0),
                    error
                );
                break;
            }
        }
    }
    ensure!(
        parents.contains_key(&std::process::id()),
        "Missing process ancestry"
    );
    exclude_launchers(&mut parents, std::process::id(), &shells);
    names.retain(|pid, name| parents.contains_key(pid) && !name.is_empty());
    Ok(names)
}

pub(super) fn enumerate() -> Result<Sources> {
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
            .map(|item| (item, false))
    });
    let mut owners = HashMap::new();
    let windows = windows.into_iter().filter_map(|hwnd| unsafe {
        let (pid, handle) = window_owner(hwnd)?;
        owners.entry(pid).or_insert(handle);
        // A minimized app is still an audio choice, even without a picture.
        if IsIconic(hwnd).as_bool() {
            return None;
        }
        let item = interop.CreateForWindow(hwnd).ok()?;
        let mut current = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut current));
        (pid == current).then_some((item, true))
    });

    let mut picker = PICKER.lock().unwrap();
    picker.entries.clear();
    picker.apps.clear();
    let mut sources = Sources::default();
    for (item, is_window) in displays.chain(windows) {
        let Ok(size) = item.Size() else { continue };
        let name = if !is_window {
            format!(
                "Screen {} ({}×{})",
                sources.pictures.len() + 1,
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
        let source = if is_window {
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
            }),
        ));
        sources.pictures.push(Source { source, name });
    }
    ensure!(
        !sources.pictures.is_empty(),
        "No accessible Windows capture sources"
    );
    // Snapshot only after pinning the owners. Unknown ancestry means no apps.
    let candidates = audio_candidates().unwrap_or_default();
    for (pid, owner) in owners {
        let Some(name) = candidates.get(&pid) else {
            continue;
        };
        picker.last = picker
            .last
            .checked_add(1)
            .context("Picker tokens exhausted")?;
        let token = picker.last;
        picker.apps.push((
            token,
            Arc::new(AudioApp {
                pid,
                _process: owner,
            }),
        ));
        sources.apps.push((token, format!("{name} ({pid})")));
    }
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_audio_excludes_the_shell_and_all_launchers_but_not_siblings() {
        let mut parents = HashMap::from([(1, 0), (2, 1), (3, 2), (4, 2), (5, 1)]);
        exclude_launchers(&mut parents, 3, &[1, 5]);
        assert_eq!(parents, HashMap::from([(4, 2)]));
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop with a capturable monitor"]
    fn refreshing_the_picker_expires_old_tokens_without_retargeting_a_running_share() {
        let _apartment = super::super::Apartment::enter().unwrap();
        let old = enumerate().unwrap().pictures[0].source;
        let ShareSource::Display(id) = old else {
            panic!("missing display")
        };
        let running = lookup(old).unwrap();
        assert!(lookup(ShareSource::Window(id)).is_none());
        assert!(!enumerate().unwrap().pictures.is_empty());
        assert!(lookup(old).is_none());
        assert!(running.item.Size().unwrap().Width > 0);
    }
}
