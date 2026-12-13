//! WASAPI process loopback. Both share kinds use the virtual process device;
//! falling back to a render endpoint would broaden what we capture.

mod packets;

use std::{mem::ManuallyDrop, ptr, slice, sync::mpsc, thread, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_FAILED, WAIT_TIMEOUT},
    Media::Audio::*,
    System::{
        Com::{BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, StructuredStorage::*},
        Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        Variant::VT_BLOB,
    },
};
use windows_core::{ComObject, Interface, Owned, Ref, implement};

use super::super::RATE;
use super::{CHUNK, Worker};
use packets::Packets;

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activation {
    complete: mpsc::Sender<()>,
    params: AUDIOCLIENT_ACTIVATION_PARAMS,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activation_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows_core::Result<()> {
        // The worker may already have been cancelled.
        let _ = self.complete.send(());
        Ok(())
    }
}

fn check_alive(process: Option<&Owned<HANDLE>>) -> Result<()> {
    if let Some(process) = process {
        match unsafe { WaitForSingleObject(**process, 0) } {
            WAIT_TIMEOUT => (),
            WAIT_FAILED => {
                return Err(std::io::Error::last_os_error()).context("Checking shared process");
            }
            _ => bail!("Shared process exited"),
        }
    }
    Ok(())
}

fn activate(
    worker: &Worker,
    target: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    process: Option<&Owned<HANDLE>>,
) -> Result<IAudioClient> {
    let (complete, rx) = mpsc::channel();
    let callback = ComObject::new(Activation {
        complete,
        params: AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: target,
            },
        },
    });
    // PROPVARIANT normally frees its BLOB. Here the payload belongs to the
    // callback, which Windows retains even if we stop waiting for activation.
    let blob = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: ptr::from_ref(&callback.params).cast::<u8>().cast_mut(),
                    },
                },
                ..Default::default()
            }),
        },
    });
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*blob),
            callback.as_interface::<IActivateAudioInterfaceCompletionHandler>(),
        )
    }
    .context("Activating process loopback")?;
    loop {
        ensure!(!worker.stopped(), "Audio capture cancelled");
        check_alive(process)?;
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(()) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("Audio activation callback disconnected")
            }
        }
    }
    let mut hr = Default::default();
    let mut interface = None;
    unsafe { operation.GetActivateResult(&mut hr, &mut interface) }?;
    hr.ok().context("Process loopback activation failed")?;
    Ok(interface.context("Missing loopback interface")?.cast()?)
}

fn target(pid: Option<u32>) -> AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
    let (pid, mode) = match pid {
        Some(pid) => (pid, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE),
        None => (
            std::process::id(),
            PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        ),
    };
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
        TargetProcessId: pid,
        ProcessLoopbackMode: mode,
    }
}

pub(super) fn run(worker: &mut Worker, pid: Option<u32>) -> Result<()> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .context("Initializing COM for audio capture")?;
    let _apartment = Apartment;

    // Display pins the selected PID across handoff. Keep our own handle to
    // its original process and observe exit even while WASAPI has no packets.
    let process = pid
        .map(|pid| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid).map(|h| Owned::new(h)) })
        .transpose()
        .context("Opening shared audio process")?;
    check_alive(process.as_ref())?;
    let client = activate(worker, target(pid), process.as_ref())?;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            200_000,
            0,
            &format,
            None,
        )
    }
    .context("Initializing loopback PCM stream")?;
    let capture: IAudioCaptureClient = unsafe { client.GetService() }?;
    unsafe { client.Start() }.context("Starting audio capture")?;
    let result = stream(worker, &capture, process.as_ref());
    worker.end();
    let stop = unsafe { client.Stop() }.context("Stopping audio capture");
    result.and(stop)
}

fn stream(
    worker: &mut Worker,
    capture: &IAudioCaptureClient,
    process: Option<&Owned<HANDLE>>,
) -> Result<()> {
    check_alive(process)?;
    worker.ready(None)?;
    let mut packets = Packets::default();
    while !worker.stopped() {
        check_alive(process)?;
        if unsafe { capture.GetNextPacketSize() }? == 0 {
            thread::sleep(Duration::from_millis(4));
            continue;
        }
        let (mut data, mut frames, mut flags) = (ptr::null_mut(), 0, 0);
        unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }?;
        // AUDCLNT_S_BUFFER_EMPTY: no buffer acquired.
        if frames == 0 {
            continue;
        }
        if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
            packets.clear();
        }
        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
            packets.silence(frames as usize);
        } else {
            // WASAPI guarantees `frames` of the initialized format until release.
            packets.append(unsafe { slice::from_raw_parts(data.cast::<i16>(), frames as usize) });
        }
        unsafe { capture.ReleaseBuffer(frames) }?;
        check_alive(process)?;
        packets.emit(|chunk| worker.audio(chunk));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn observes_target_exit_without_waiting_for_audio() {
        // The shell waits on stdin, so we control exactly when it exits.
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/q"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let process =
            unsafe { Owned::new(OpenProcess(PROCESS_SYNCHRONIZE, false, child.id()).unwrap()) };
        check_alive(Some(&process)).unwrap();
        child.wait().unwrap(); // closes stdin before waiting
        assert!(check_alive(Some(&process)).is_err());
    }

    #[test]
    fn window_includes_only_its_tree_display_excludes_our_tree() {
        let window = target(Some(91));
        assert_eq!(window.TargetProcessId, 91);
        assert_eq!(
            window.ProcessLoopbackMode,
            PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
        );
        let display = target(None);
        assert_eq!(display.TargetProcessId, std::process::id());
        assert_eq!(
            display.ProcessLoopbackMode,
            PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
        );
    }
}
