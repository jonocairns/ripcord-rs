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
            EnumChildWindows, EnumWindows, GWL_EXSTYLE, GetClassNameW, GetShellWindow,
            GetWindowLongW, GetWindowThreadProcessId, IsChild, IsIconic, IsWindowVisible,
            WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, HRESULT, Owned, factory},
};

use super::{ShareSource, Source, Sources};

pub(in super::super) struct Target {
    pub item: GraphicsCaptureItem,
    // The HWND and its original PID are only for checking window lifetime.
    window: Option<(isize, u32)>,
    closed: Arc<AtomicBool>,
    closed_token: i64,
}

impl Target {
    pub fn check_open(&self) -> Result<()> {
        ensure!(!self.closed.load(Ordering::Acquire), "Shared source closed");
        // WGC can queue Closed on the picker thread, which has no message
        // loop. A minimized or static window still has its original owner.
        if let Some((hwnd, pid)) = self.window {
            ensure!(
                window_matches(HWND(hwnd as *mut _), pid),
                "Shared window closed"
            );
        }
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
        pin_owner(hwnd, pid)
    }
}

fn window_matches(hwnd: HWND, pid: u32) -> bool {
    let mut current = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut current)) != 0 && current == pid }
}

fn pin_owner(hwnd: HWND, pid: u32) -> Option<(u32, OwnedHandle)> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let owner = OwnedHandle::from_raw_handle(handle.0);
        window_matches(hwnd, pid).then_some((pid, owner))
    }
}

fn window_class(hwnd: HWND) -> Option<String> {
    let mut name = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut name) };
    (len > 0).then(|| String::from_utf16_lossy(&name[..len as usize]))
}

// A UWP frame can have several CoreWindows, but they must identify one
// app. Never use the shared frame host itself as the loopback target.
fn core_window(host: u32, cores: &[(HWND, u32)]) -> Option<(HWND, u32)> {
    let &(hwnd, pid) = cores.first()?;
    (pid != 0 && pid != host && cores.iter().all(|(_, id)| *id == pid)).then_some((hwnd, pid))
}

fn audio_owner(frame: HWND, owner: (u32, OwnedHandle)) -> Option<(u32, OwnedHandle)> {
    if window_class(frame)? != "ApplicationFrameWindow" {
        return Some(owner);
    }
    let mut children = Vec::<HWND>::new();
    let mut cores = Vec::new();
    unsafe {
        // As with EnumWindows, the callback runs synchronously.
        let _ = EnumChildWindows(
            Some(frame),
            Some(window),
            LPARAM((&raw mut children) as isize),
        );
        for child in children {
            if window_class(child)? == "Windows.UI.Core.CoreWindow" {
                let mut pid = 0;
                GetWindowThreadProcessId(child, Some(&mut pid));
                cores.push((child, pid));
            }
        }
        let (child, pid) = core_window(owner.0, &cores)?;
        let app = pin_owner(child, pid)?;
        IsChild(frame, child).as_bool().then_some(app)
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
            if name.eq_ignore_ascii_case("explorer.exe")
                || name.eq_ignore_ascii_case("ApplicationFrameHost.exe")
            {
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
            .map(|item| (item, None, None))
    });
    let mut owners = HashMap::new();
    let windows = windows.into_iter().filter_map(|hwnd| unsafe {
        let (pid, handle) = window_owner(hwnd)?;
        // Minimized windows can still identify an audio source, unless
        // Windows detached the app's CoreWindow from its host frame.
        let item = if IsIconic(hwnd).as_bool() {
            None
        } else {
            interop.CreateForWindow::<GraphicsCaptureItem>(hwnd).ok()
        };
        if !window_matches(hwnd, pid) {
            return None;
        }
        let owner = audio_owner(hwnd, (pid, handle)).map(|(app, process)| {
            owners.entry(app).or_insert(process);
            app
        });
        item.map(|item| (item, Some((hwnd.0 as isize, pid)), owner))
    });

    let mut picker = PICKER.lock().unwrap();
    picker.entries.clear();
    picker.apps.clear();
    let mut pictures = Vec::new();
    for (item, window, owner) in displays.chain(windows) {
        let Ok(size) = item.Size() else { continue };
        let name = if window.is_none() {
            format!(
                "Screen {} ({}×{})",
                pictures.len() + 1,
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
        let source = if window.is_some() {
            ShareSource::Window(picker.last)
        } else {
            ShareSource::Display(picker.last)
        };
        picker.entries.push((
            source,
            Arc::new(Target {
                item,
                window,
                closed,
                closed_token,
            }),
        ));
        pictures.push((source, name, owner));
    }
    ensure!(
        !pictures.is_empty(),
        "No accessible Windows capture sources"
    );
    // Snapshot only after pinning the owners. Unknown ancestry means no apps.
    let candidates = audio_candidates().unwrap_or_default();
    let mut tokens = HashMap::new();
    let mut apps = Vec::new();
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
        tokens.insert(pid, token);
        apps.push((token, format!("{name} ({pid})")));
    }
    let pictures = pictures
        .into_iter()
        .map(|(source, name, pid)| Source {
            source,
            name,
            owner: pid.and_then(|id| tokens.get(&id).copied()),
        })
        .collect();
    Ok(Sources { pictures, apps })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_a_window_ends_its_lifetime_even_while_the_process_runs() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow};
        use windows::core::w;

        // A hidden window needs neither a capture device nor a message loop.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                None,
                Default::default(),
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let pid = std::process::id();
        assert!(window_matches(hwnd, pid));
        assert!(!window_matches(hwnd, pid + 1));
        unsafe { DestroyWindow(hwnd) }.unwrap();
        assert!(!window_matches(hwnd, pid));
    }

    #[test]
    fn a_frame_needs_one_distinct_core_app_for_audio() {
        let child = HWND::default();
        assert_eq!(
            core_window(8, &[(child, 42), (child, 42)]),
            Some((child, 42))
        );
        assert_eq!(core_window(8, &[]), None);
        assert_eq!(core_window(8, &[(child, 8)]), None);
        assert_eq!(core_window(8, &[(child, 0)]), None);
        assert_eq!(core_window(8, &[(child, 42), (child, 51)]), None);
    }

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
