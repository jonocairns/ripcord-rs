//! Windows Graphics Capture. Picker entries hold the OS capture object, not a
//! reusable HWND/HMONITOR. The worker never reopens a source by handle or name.

mod gpu;
mod picker;

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
pub(super) use picker::{lookup, lookup_app};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{Capture::Direct3D11CaptureFramePool, DirectX::DirectXPixelFormat},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

use super::{Preset, ShareSource, Source, Sources, Worker};

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // Both entry points keep this guard on the calling thread.
        unsafe { RoUninitialize() };
    }
}

pub fn list_sources() -> Option<Sources> {
    let _apartment = Apartment::enter().ok()?;
    picker::enumerate().ok()
}

pub(super) fn run(worker: &mut Worker, target: &picker::Target, preset: Preset) -> Result<()> {
    let _apartment = Apartment::enter()?;
    target.check_open()?;
    let mut size = target.item.Size()?;
    ensure!(
        size.Width > 0 && size.Height > 0,
        "Source has no capture area"
    );

    let mut gpu = gpu::Readback::new()?;
    let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&gpu.device, format, 2, size)?;
    let session = pool.CreateCaptureSession(&target.item)?;
    // WGC can default to 16 ms. Ask for 1 ms (100 ns ticks) and pace below.
    // Older Windows versions lack this setting, so keep their default.
    if preset.fps == 120
        && let Err(error) = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000 })
    {
        tracing::debug!(%error, "Using the default Windows capture interval");
    }
    // Only notifications cross threads. Neither the event handler nor WGC can
    // queue an unbounded number of frames while libwebrtc is busy.
    let (wake, events) = mpsc::sync_channel(1);
    let arrived = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
        let _ = wake.try_send(());
        Ok(())
    }))?;
    let result = (|| -> Result<()> {
        session
            .StartCapture()
            .context("Windows refused to start capture")?;
        let started = Instant::now();
        let mut ready = false;
        let interval = Duration::from_secs_f64(1.0 / f64::from(preset.fps));
        let mut due = started;
        let mut latest = None;
        while !worker.stopped() {
            target.check_open()?;
            ensure!(
                ready || started.elapsed() < Duration::from_secs(5),
                "Windows delivered no capture frame"
            );
            // Drain on each wake so a fast source doesn't fill the pool. Keep
            // the last frame for the next deadline even if updates then stop.
            let wait = if latest.is_some() {
                due.saturating_duration_since(Instant::now())
            } else {
                Duration::from_millis(100)
            };
            match events.recv_timeout(wait) {
                Ok(()) => (),
                Err(mpsc::RecvTimeoutError::Timeout) if latest.is_some() => (),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    gpu.check_device()?;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Capture frame pool closed"),
            }
            for _ in 0..2 {
                match pool.TryGetNextFrame() {
                    Ok(frame) => latest = Some(frame),
                    // A successful null interface (empty pool) in windows-rs.
                    Err(e) if e.code().is_ok() => break,
                    Err(e) => return Err(e.into()),
                }
            }
            if Instant::now() < due {
                continue;
            }
            let Some(frame) = latest.take() else { continue };
            let content = frame.ContentSize()?;
            if content.Width < 1 || content.Height < 1 {
                continue;
            }
            if content != size {
                // A growing frame is clipped; a shrinking frame has undefined
                // pixels outside ContentSize. Never publish the transition.
                drop(frame);
                pool.Recreate(&gpu.device, format, 2, content)?;
                size = content;
                continue;
            }
            let now = Instant::now();
            let Some(buffer) = gpu.convert(&frame, content, preset)? else {
                continue;
            };
            due = (due + interval).max(now + interval / 2);
            drop(frame);
            if worker.stopped() {
                break;
            }
            target.check_open()?;
            if !ready {
                worker.ready()?;
                ready = true;
            }
            worker.video(buffer);
        }
        Ok(())
    })();
    // Silence loopback before waiting on the graphics driver to close.
    worker.end();
    let _ = pool.RemoveFrameArrived(arrived);
    // Explicitly stop WGC before releasing the device, also on startup errors.
    let _ = session.Close();
    let _ = pool.Close();
    result
}
