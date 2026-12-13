//! The driver, COM apartment and native resources for each stream stay on
//! one thread. Video and loopback share a lifetime: losing either stops both.

mod audio;
mod camera;
mod display;

use std::{
    sync::{Arc, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, ensure};
use livekit::webrtc::video_frame::I420Buffer;
use tokio::sync::oneshot;

use super::{CHUNK, Camera, Capture, Preset, ShareSource, Sink, Source};
pub use camera::list_cameras;
pub use display::list_sources;

struct Worker {
    sink: Arc<Sink>,
    started: Option<oneshot::Sender<Result<()>>>,
}

impl Worker {
    fn ready(&mut self) -> Result<()> {
        ensure!(!self.stopped(), "Capture cancelled");
        self.started
            .take()
            .unwrap()
            .send(Ok(()))
            .map_err(|_| anyhow!("Capture cancelled"))
    }

    fn stopped(&self) -> bool {
        !self.sink.active()
    }

    fn end(&self) {
        if self.started.is_none() && !self.stopped() {
            self.sink.end();
        }
    }

    fn video(&self, buffer: I420Buffer) {
        self.sink.video(buffer);
    }

    fn audio(&self, samples: &[i16]) {
        self.sink.audio(samples);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Also covers an unexpected driver thread exit. Expiry and explicit
        // stops are handled by the session and have their own UI state.
        self.end();
    }
}

impl Capture {
    fn new(sink: Sink) -> Self {
        Self {
            workers: Vec::new(),
            sink: Arc::new(sink),
        }
    }

    async fn start(
        &mut self,
        run: impl FnOnce(&mut Worker) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let (started, ready) = oneshot::channel();
        let (done, finished) = oneshot::channel();
        let mut worker = Worker {
            sink: self.sink.clone(),
            started: Some(started),
        };
        let mut stop = self.sink.stop.clone();
        thread::Builder::new()
            .name("ripcord-capture".into())
            .spawn(move || {
                if !worker.stopped() {
                    let result = run(&mut worker);
                    if let Some(tx) = worker.started.take() {
                        worker.sink.ended.store(true, Ordering::Release);
                        let _ = tx.send(Err(result
                            .err()
                            .unwrap_or_else(|| anyhow!("Capture ended during startup"))));
                    } else if let Err(error) = result {
                        tracing::warn!(%error, "Capture stopped");
                    }
                }
                drop(worker);
                let _ = done.send(());
            })?;
        self.workers.push(finished);
        tokio::select! {
            result = ready => result.context("Capture worker exited")?,
            _ = stop.changed() => Err(anyhow!("Capture cancelled")),
            _ = tokio::time::sleep(Duration::from_secs(10)) => Err(anyhow!("Timed out starting capture")),
        }
    }

    pub async fn screen(
        source: ShareSource,
        preset: Preset,
        with_audio: bool,
        mut sink: Sink,
    ) -> Result<Self> {
        if source == ShareSource::Synthetic {
            let mut capture = Self::new(sink);
            capture
                .start(move |worker| synthetic(worker, preset, with_audio))
                .await?;
            return Ok(capture);
        }
        let target =
            display::lookup(source).context("That source has expired. Choose it again.")?;
        let pid = target.audio_pid();
        // A missing PID means system audio only for an explicit display share.
        if matches!(source, ShareSource::Window(_)) && pid.is_none() {
            sink.audio = None;
        }
        let mut capture = Self::new(sink);
        let video = target.clone();
        capture
            .start(move |worker| display::run(worker, &video, preset))
            .await?;
        if with_audio && capture.sink.audio.is_some() {
            // Keep the picker target's process handle pinned until WASAPI is ready.
            capture.start(move |worker| audio::run(worker, pid)).await?;
        }
        Ok(capture)
    }

    pub async fn camera(id: String, preset: Preset, sink: Sink) -> Result<Self> {
        if id == "ripcord:synthetic" {
            return Self::screen(ShareSource::Synthetic, preset, false, sink).await;
        }
        ensure!(!id.contains('\0'), "Invalid camera id");
        let mut capture = Self::new(sink);
        capture
            .start(move |worker| camera::run(worker, id, preset))
            .await?;
        Ok(capture)
    }

    pub async fn stop(mut self) {
        self.sink.ended.store(true, Ordering::Release);
        // A wedged driver must not block leave or another capture forever.
        // Its worker owns its resources and cannot send after this point.
        let drain = async {
            for finished in self.workers.drain(..) {
                let _ = finished.await;
            }
        };
        if tokio::time::timeout(Duration::from_secs(2), drain)
            .await
            .is_err()
        {
            tracing::warn!("Capture driver has not returned from shutdown");
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // Includes cancellation, start timeout and partial startup (e.g. a
        // valid window whose process loopback could not be opened).
        self.sink.ended.store(true, Ordering::Release);
    }
}

// Exercise the same worker, LiveKit and stop paths in headless Windows CI.
fn synthetic(worker: &mut Worker, preset: Preset, audio: bool) -> Result<()> {
    let tone: Vec<i16> = (0..CHUNK)
        .map(|i| ((i as f32 * std::f32::consts::PI / 40.).sin() * 10_000.) as i16)
        .collect();
    let period = Duration::from_secs_f64(1. / f64::from(preset.fps));
    let mut video_due = Instant::now();
    let mut audio_due = video_due;
    let mut row = 0;
    worker.ready()?;
    while !worker.stopped() {
        let now = Instant::now();
        if audio && now >= audio_due {
            worker.audio(&tone);
            audio_due = audio_due.max(now - Duration::from_millis(10)) + Duration::from_millis(10);
        }
        if now >= video_due {
            let mut buffer = I420Buffer::new(preset.width, preset.height);
            let stride = buffer.strides().0 as usize;
            let (y, u, v) = buffer.data_mut();
            y.fill(64);
            y[row * stride..(row + 1) * stride].fill(220);
            row = (row + 3) % preset.height as usize;
            u.fill(128);
            v.fill(128);
            worker.video(buffer);
            video_due = video_due.max(now - period) + period;
        }
        let next = if audio {
            audio_due.min(video_due)
        } else {
            video_due
        };
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use livekit::webrtc::video_source::native::NativeVideoSource;
    use tokio::sync::{mpsc, watch};

    #[tokio::test]
    async fn losing_video_stops_its_audio_and_reports_the_end_once() {
        let (_stop, rx) = watch::channel(());
        let (ended, mut events) = mpsc::unbounded_channel();
        let mut capture = Capture::new(Sink::new(
            NativeVideoSource::default(),
            None,
            rx,
            move || {
                ended.send(()).unwrap();
            },
        ));
        let (close, closed) = std::sync::mpsc::channel();
        capture
            .start(move |video| {
                video.ready()?;
                closed.recv()?;
                Ok(())
            })
            .await
            .unwrap();
        let (done, stopped) = oneshot::channel();
        capture
            .start(move |audio| {
                audio.ready()?;
                while !audio.stopped() {
                    thread::sleep(Duration::from_millis(5));
                }
                done.send(()).unwrap();
                Ok(())
            })
            .await
            .unwrap();
        close.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), stopped)
            .await
            .unwrap()
            .unwrap();
        capture.stop().await;
        assert_eq!(events.recv().await, Some(()));
        assert_eq!(events.recv().await, None);
    }

    #[tokio::test]
    async fn stop_during_open_rejects_a_late_driver_and_never_reports_a_device_loss() {
        let (stop, rx) = watch::channel(());
        let mut capture = Capture::new(Sink::new(NativeVideoSource::default(), None, rx, || {
            panic!("explicit stop reported as device loss")
        }));
        let (release, driver) = std::sync::mpsc::channel();
        let (late, result) = oneshot::channel();
        let start = capture.start(move |worker| {
            stop.send_replace(());
            driver.recv()?;
            late.send(worker.ready().is_err()).unwrap();
            Ok(())
        });
        assert!(
            tokio::time::timeout(Duration::from_secs(2), start)
                .await
                .unwrap()
                .is_err()
        );
        release.send(()).unwrap();
        capture.stop().await;
        assert!(result.await.unwrap());
    }
}
