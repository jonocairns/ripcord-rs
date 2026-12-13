//! Media Foundation cameras. Only the worker can publish: the native callback
//! owns a channel sender, never a worker, reader, or LiveKit source.

use std::{
    ptr,
    sync::mpsc::{self, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use livekit::webrtc::video_frame::I420Buffer;
use windows::{
    Win32::{Foundation::E_ACCESSDENIED, Media::MediaFoundation::*, System::Com::*},
    core::{Error as WinError, GUID, HRESULT, Interface, Ref, Result as WinResult, implement},
};

use super::{Camera, Preset, Worker};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn with_mf<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = MFStartup(MF_VERSION, MFSTARTUP_LITE)
            .map_err(Into::into)
            .and_then(|()| {
                let result = f();
                let _ = MFShutdown();
                result
            });
        CoUninitialize();
        result
    }
}

fn attributes(size: u32) -> Result<IMFAttributes> {
    let mut attrs = None;
    unsafe { MFCreateAttributes(&mut attrs, size)? };
    attrs.context("Media Foundation did not create attributes")
}

fn text(attrs: &IMFAttributes, key: &GUID) -> Result<String> {
    unsafe {
        let len = attrs.GetStringLength(key)? as usize;
        let mut wide = vec![0; len + 1];
        attrs.GetString(key, &mut wide, None)?;
        Ok(String::from_utf16(&wide[..len])?)
    }
}

fn devices() -> Result<Vec<(Camera, IMFActivate)>> {
    let attrs = attributes(1)?;
    unsafe {
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let mut array = ptr::null_mut();
        let mut count = 0;
        MFEnumDeviceSources(&attrs, &mut array, &mut count)?;
        let mut devices = Vec::new();
        for i in 0..count as usize {
            // Move the COM reference out of MF's allocation; each reference
            // is released by Rust (including entries without a usable ID).
            let Some(device) = array.add(i).read() else {
                continue;
            };
            if let Ok(id) = text(
                &device,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            ) && !id.is_empty()
            {
                let name = text(&device, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                    .unwrap_or_else(|_| "Camera".into());
                devices.push((Camera { id, name }, device));
            }
        }
        CoTaskMemFree(Some(array.cast()));
        Ok(devices)
    }
}

pub fn list_cameras() -> Vec<Camera> {
    // The settings executor has just listed CPAL devices; WASAPI can leave
    // it in a single-threaded apartment. Enumerate in a fresh MTA instead.
    std::thread::spawn(|| {
        with_mf(|| Ok(devices()?.into_iter().map(|(camera, _)| camera).collect())).unwrap_or_else(
            |error| {
                tracing::warn!(%error, "Could not list cameras");
                Vec::new()
            },
        )
    })
    .join()
    .unwrap_or_default()
}

fn select<T>(devices: Vec<(Camera, T)>, id: &str) -> Result<T> {
    devices
        .into_iter()
        .find(|(camera, _)| id.is_empty() || camera.id == id)
        .map(|(_, device)| device)
        .context("That camera is unavailable. Choose a camera in Settings > Voice & video.")
}

pub(super) fn run(worker: &mut Worker, id: String, preset: Preset) -> Result<()> {
    let result = with_mf(|| unsafe {
        let device = select(devices()?, &id)?;
        let source: IMFMediaSource = device
            .ActivateObject()
            .context("Could not open the camera")?;
        let result = capture(worker, preset, &source);
        worker.end();
        let closed = device.ShutdownObject();
        result.and(closed.map_err(Into::into))
    });
    if result
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<WinError>())
        .is_some_and(|e| e.code() == E_ACCESSDENIED)
    {
        return result.context("Allow desktop apps to access the camera in Windows Settings > Privacy & security > Camera");
    }
    result
}

// Select a native mode before asking the video processor for I420. Otherwise
// it can upscale the camera's first mode (often VGA) even on a 720p camera.
fn select_mode(reader: &IMFSourceReader, preset: Preset) -> Result<()> {
    let mut modes = Vec::new();
    for index in 0.. {
        let mode = match unsafe { reader.GetNativeMediaType(VIDEO, index) } {
            Ok(mode) => mode,
            Err(e) if e.code() == MF_E_NO_MORE_TYPES => break,
            Err(e) => return Err(e.into()),
        };
        let (Ok(size), Ok(rate)) = (unsafe {
            (
                mode.GetUINT64(&MF_MT_FRAME_SIZE),
                mode.GetUINT64(&MF_MT_FRAME_RATE),
            )
        }) else {
            continue;
        };
        let (width, height) = ((size >> 32) as u32, size as u32);
        let (num, den) = ((rate >> 32) as u32, rate as u32);
        if num == 0 || den == 0 {
            continue;
        }
        let fps = (f64::from(num) / f64::from(den)).round() as u32;
        let distance = width.abs_diff(preset.width) + height.abs_diff(preset.height);
        modes.push(((fps < preset.fps, distance, fps.abs_diff(preset.fps)), mode));
    }
    // Some drivers omit frame rates. In that case keep their default mode.
    if let Some((_, mode)) = modes.into_iter().min_by_key(|(rank, _)| *rank) {
        unsafe {
            reader
                .cast::<IMFSourceReaderEx>()?
                .SetNativeMediaType(VIDEO, &mode)?
        };
    }
    Ok(())
}

fn capture(worker: &mut Worker, preset: Preset, source: &IMFMediaSource) -> Result<()> {
    let (sender, receiver) = mpsc::channel();
    let callback: IMFSourceReaderCallback = Callback { sender, preset }.into();
    let attrs = attributes(3)?;
    let size = (u64::from(preset.width) << 32) | u64::from(preset.height);
    let reader = unsafe {
        attrs.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)?;
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        // The activation object shuts the source down after the reader drops.
        attrs.SetUINT32(&MF_SOURCE_READER_DISCONNECT_MEDIASOURCE_ON_SHUTDOWN, 1)?;
        let reader = MFCreateSourceReaderFromMediaSource(source, &attrs)?;
        select_mode(&reader, preset).context("Could not select a camera format")?;
        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_I420)?;
        output.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        reader
            .SetCurrentMediaType(VIDEO, None, &output)
            .context("Camera cannot deliver the requested video format")?;
        reader
    };
    let verify_format = || -> Result<()> {
        let current = unsafe { reader.GetCurrentMediaType(VIDEO)? };
        ensure!(
            unsafe {
                current.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_I420
                    && current.GetUINT64(&MF_MT_FRAME_SIZE)? == size
            },
            "Unexpected camera output format"
        );
        Ok(())
    };
    verify_format()?;
    let mut starting = true;
    let mut last_frame = Instant::now();
    while !worker.stopped() {
        // Async mode permits only one outstanding request here. Never block
        // stopping on a missing callback (e.g. after a device disappears).
        unsafe { reader.ReadSample(VIDEO, 0, None, None, None, None)? };
        let (flags, frame) = loop {
            if worker.stopped() {
                return Ok(());
            }
            ensure!(
                last_frame.elapsed() < Duration::from_secs(5),
                "Camera stopped delivering frames"
            );
            match receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(result) => break result?,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => bail!("Camera reader disconnected"),
            }
        };
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            verify_format()?;
        }
        if let Some(buffer) = frame {
            if starting {
                worker.ready()?;
                starting = false;
            }
            worker.video(buffer);
            last_frame = Instant::now();
        }
    }
    Ok(())
}

#[implement(IMFSourceReaderCallback)]
struct Callback {
    sender: Sender<Result<(u32, Option<I420Buffer>)>>,
    preset: Preset,
}

impl IMFSourceReaderCallback_Impl for Callback_Impl {
    fn OnReadSample(
        &self,
        status: HRESULT,
        _: u32,
        flags: u32,
        _: i64,
        sample: Ref<IMFSample>,
    ) -> WinResult<()> {
        let frame = (|| {
            status.ok()?;
            ensure!(
                flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 == 0,
                "Camera capture ended"
            );
            Ok((
                flags,
                sample
                    .as_ref()
                    .map(|s| copy_frame(s, self.preset))
                    .transpose()?,
            ))
        })();
        let _ = self.sender.send(frame);
        Ok(())
    }

    fn OnEvent(&self, _: u32, event: Ref<IMFMediaEvent>) -> WinResult<()> {
        if let Some(event) = event.as_ref() {
            let status = unsafe { event.GetStatus() }.and_then(|hr| hr.ok());
            if let Err(e) = status {
                let _ = self.sender.send(Err(e.into()));
            }
        }
        Ok(())
    }

    fn OnFlush(&self, _: u32) -> WinResult<()> {
        Ok(())
    }
}

fn copy_frame(sample: &IMFSample, preset: Preset) -> Result<I420Buffer> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut data = ptr::null_mut();
        let mut len = 0;
        // IMFMediaBuffer::Lock on a 2-D buffer gives a contiguous image
        // without the surface's pitch padding. Reject mismatched layouts.
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let mut dst = I420Buffer::new(preset.width, preset.height);
        let (y, u, v) = dst.data_mut();
        let valid = !data.is_null() && len as usize == y.len() + u.len() + v.len();
        if valid {
            let packed = std::slice::from_raw_parts(data, len as usize);
            let (src_y, rest) = packed.split_at(y.len());
            let (src_u, src_v) = rest.split_at(u.len());
            y.copy_from_slice(src_y);
            u.copy_from_slice(src_u);
            v.copy_from_slice(src_v);
        }
        buffer.Unlock()?;
        ensure!(
            valid,
            "Camera delivered an incomplete or unsupported I420 frame"
        );
        Ok(dst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_camera_never_falls_back_to_the_default_or_a_duplicate_name() {
        let devices = || {
            ["first", "second"]
                .map(|id| {
                    (
                        Camera {
                            id: id.into(),
                            name: "USB Camera".into(),
                        },
                        id,
                    )
                })
                .to_vec()
        };
        assert_eq!(select(devices(), "second").unwrap(), "second");
        assert!(select(devices(), "unplugged").is_err());
        assert_eq!(select(devices(), "").unwrap(), "first");
        assert!(select::<()>(vec![], "").is_err());
    }

    #[test]
    fn sample_preserves_luma_and_both_chroma_planes_and_rejects_a_short_frame() -> Result<()> {
        with_mf(|| unsafe {
            let preset = Preset {
                name: "test",
                width: 4,
                height: 2,
                fps: 30,
            };
            let bytes = [0, 1, 2, 3, 4, 5, 6, 7, 90, 91, 180, 181];
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut data = ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;

            let frame = copy_frame(&sample, preset)?;
            let (y, u, v) = frame.data();
            assert_eq!(y, &[0, 1, 2, 3, 4, 5, 6, 7]);
            assert_eq!(u, &[90, 91]);
            assert_eq!(v, &[180, 181]);
            buffer.SetCurrentLength(11)?;
            assert!(copy_frame(&sample, preset).is_err());
            Ok(())
        })
    }
}
