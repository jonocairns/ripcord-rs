//! Mic capture and speaker playback with cpal. libwebrtc's audio processing
//! module (APM: echo cancellation, noise suppression, gain control,
//! high-pass) runs in between, laid out as in the media spike and Zed: cpal
//! runs on its own thread, mic chunks of 10 ms go through `process_stream`,
//! and everything played goes through `process_reverse_stream`. The stream
//! delay comes from cpal's capture and playback timestamps.
//!
//! `RIPCORD_FAKE_AUDIO=1` replaces the mic with a 440 Hz tone and plays
//! nothing, for the headless tests.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use futures_util::StreamExt;
use livekit::{
    prelude::*,
    webrtc::{
        audio_frame::AudioFrame,
        audio_source::{AudioSourceOptions, RtcAudioSource, native::NativeAudioSource},
        audio_stream::native::NativeAudioStream,
        native::apm::AudioProcessingModule,
    },
};

pub const RATE: u32 = 48_000;
/// 10 ms of mono audio, the unit the APM and the audio sources work in.
pub const CHUNK: usize = 480;

pub type PcmSender = tokio::sync::mpsc::UnboundedSender<Vec<i16>>;

/// An audio track fed with 10 ms mono chunks sent to the returned sender.
/// Call inside the tokio runtime.
pub fn pcm_track(name: &str) -> (LocalAudioTrack, PcmSender) {
    let native = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 50);
    let track = LocalAudioTrack::create_audio_track(name, RtcAudioSource::Native(native.clone()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<i16>>();
    tokio::spawn(async move {
        while let Some(chunk) = rx.recv().await {
            let frame = AudioFrame {
                data: chunk.into(),
                sample_rate: RATE,
                num_channels: 1,
                samples_per_channel: CHUNK as u32,
            };
            let _ = native.capture_frame(&frame).await;
        }
    });
    (track, tx)
}

/// The chosen devices by name; `None` is the system default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    pub input: Option<String>,
    pub output: Option<String>,
}

/// The input and output device names cpal can open.
pub fn list_devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let names = |devices: Option<Vec<cpal::Device>>| {
        devices
            .unwrap_or_default()
            .iter()
            .filter_map(|d| d.name().ok())
            .collect()
    };
    (
        names(host.input_devices().ok().map(Iterator::collect)),
        names(host.output_devices().ok().map(Iterator::collect)),
    )
}

#[derive(Default)]
struct Jitter {
    buf: VecDeque<i16>,
    playing: bool,
}

/// Remote audio waiting to be played, one queue per track.
type Mixer = Arc<Mutex<HashMap<TrackSid, Jitter>>>;

#[derive(Default)]
struct Flags {
    /// Mic chunks go out only while set.
    transmitting: AtomicBool,
    /// Plays silence while set.
    deafened: AtomicBool,
}

pub struct Audio {
    mixer: Mixer,
    flags: Arc<Flags>,
    /// The mic track's sender; `None` for a listen-only session.
    mic: Option<PcmSender>,
    apm: Arc<Mutex<AudioProcessingModule>>,
    fake: bool,
    /// Dropping it stops the device thread or the tone.
    _running: std::sync::mpsc::Sender<()>,
}

impl Audio {
    /// Opens the devices: the mic only when `mic` is set, the speakers always.
    pub fn start(mic: Option<PcmSender>, devices: &Devices) -> Result<Audio> {
        let fake = std::env::var_os("RIPCORD_FAKE_AUDIO").is_some_and(|v| v == "1");
        let apm = Arc::new(Mutex::new(AudioProcessingModule::new(
            true, true, true, true,
        )));
        let (running, stop) = std::sync::mpsc::channel();
        let audio = Audio {
            mixer: Mixer::default(),
            flags: Arc::default(),
            mic,
            apm,
            fake,
            _running: running,
        };
        audio.open(devices, stop)?;
        Ok(audio)
    }

    /// Reopens on other devices. The old streams close first.
    pub fn set_devices(&mut self, devices: &Devices) -> Result<()> {
        let (running, stop) = std::sync::mpsc::channel();
        self._running = running;
        self.open(devices, stop)
    }

    fn open(&self, devices: &Devices, stop: std::sync::mpsc::Receiver<()>) -> Result<()> {
        if self.fake {
            if let Some(mic) = self.mic.clone() {
                spawn_tone(mic, self.flags.clone(), stop);
            }
            return Ok(());
        }
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (devices, mic, apm, mixer, flags) = (
            devices.clone(),
            self.mic.clone(),
            self.apm.clone(),
            self.mixer.clone(),
            self.flags.clone(),
        );
        // cpal streams are not Send, so they live on their own thread until
        // the stop sender drops.
        std::thread::Builder::new()
            .name("ripcord-audio".into())
            .spawn(
                move || match run_devices(&devices, mic, apm, mixer, flags) {
                    Ok(streams) => {
                        let _ = ready_tx.send(Ok(()));
                        let _ = stop.recv();
                        drop(streams);
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                },
            )?;
        ready_rx.recv()?
    }

    pub fn set_transmitting(&self, on: bool) {
        self.flags.transmitting.store(on, Ordering::Relaxed);
    }

    pub fn set_deafened(&self, on: bool) {
        self.flags.deafened.store(on, Ordering::Relaxed);
    }

    /// Plays a subscribed remote audio track until it ends.
    pub fn play(&self, track: RemoteAudioTrack) {
        let mixer = self.mixer.clone();
        tokio::spawn(async move {
            let sid = track.sid();
            let mut stream = NativeAudioStream::new(track.rtc_track(), RATE as i32, 1);
            while let Some(frame) = stream.next().await {
                let mut mixer = mixer.lock().unwrap();
                let queue = &mut mixer.entry(sid.clone()).or_default().buf;
                queue.extend(frame.data.iter());
                // Bound latency: keep at most 100 ms queued.
                if queue.len() > RATE as usize / 10 {
                    let excess = queue.len() - RATE as usize / 25;
                    queue.drain(..excess);
                }
            }
            mixer.lock().unwrap().remove(&sid);
        });
    }
}

/// A 440 Hz tone in place of the mic, sent while transmitting.
fn spawn_tone(mic: PcmSender, flags: Arc<Flags>, stop: std::sync::mpsc::Receiver<()>) {
    tokio::spawn(async move {
        let mut phase = 0f64;
        let step = 2.0 * std::f64::consts::PI * 440.0 / RATE as f64;
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        loop {
            tick.tick().await;
            if matches!(
                stop.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Disconnected)
            ) {
                return;
            }
            let chunk: Vec<i16> = (0..CHUNK)
                .map(|_| {
                    phase += step;
                    (phase.sin() * 8000.0) as i16
                })
                .collect();
            if flags.transmitting.load(Ordering::Relaxed) && mic.send(chunk).is_err() {
                return;
            }
        }
    });
}

fn config_48k(
    configs: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
) -> Result<cpal::StreamConfig> {
    configs
        .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
        .find(|c| c.min_sample_rate().0 <= RATE && c.max_sample_rate().0 >= RATE)
        .map(|c| c.with_sample_rate(cpal::SampleRate(RATE)).config())
        .ok_or_else(|| anyhow!("the device has no 48 kHz float format"))
}

/// The device called `name`, or the default when it is unset or gone.
fn pick(
    devices: Result<impl Iterator<Item = cpal::Device>, cpal::DevicesError>,
    name: &Option<String>,
    default: Option<cpal::Device>,
) -> Option<cpal::Device> {
    let named = name
        .as_ref()
        .and_then(|name| devices.ok()?.find(|d| d.name().is_ok_and(|n| n == *name)));
    named.or(default)
}

fn run_devices(
    devices: &Devices,
    mic: Option<PcmSender>,
    apm: Arc<Mutex<AudioProcessingModule>>,
    mixer: Mixer,
    flags: Arc<Flags>,
) -> Result<Vec<cpal::Stream>> {
    let host = cpal::default_host();
    let output = pick(
        host.output_devices(),
        &devices.output,
        host.default_output_device(),
    )
    .context("no speakers or headphones are connected")?;
    let out_config = config_48k(output.supported_output_configs()?)?;
    let mut streams = Vec::new();

    // The APM needs the time from a sample being written for playback to its
    // echo reaching the capture callback. cpal reports both halves of it.
    let output_delay_ms = Arc::new(AtomicI32::new(0));

    if let Some(mic) = mic {
        let input = pick(
            host.input_devices(),
            &devices.input,
            host.default_input_device(),
        )
        .context("no microphone is connected")?;
        let in_config = config_48k(input.supported_input_configs()?)?;
        tracing::info!(input = ?input.name(), output = ?output.name(), "audio devices");
        let in_channels = in_config.channels as usize;
        let (apm, output_delay_ms, flags) = (apm.clone(), output_delay_ms.clone(), flags.clone());
        let mut pending: Vec<i16> = Vec::with_capacity(CHUNK * 4);
        let stream = input.build_input_stream(
            &in_config,
            move |data: &[f32], info: &cpal::InputCallbackInfo| {
                let ts = info.timestamp();
                let input_delay = ts.callback.duration_since(&ts.capture).unwrap_or_default();
                let delay_ms =
                    input_delay.as_millis() as i32 + output_delay_ms.load(Ordering::Relaxed);
                for frame in data.chunks(in_channels) {
                    let mono = frame.iter().sum::<f32>() / in_channels as f32;
                    pending.push((mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
                }
                while pending.len() >= CHUNK {
                    let mut chunk: Vec<i16> = pending.drain(..CHUNK).collect();
                    // Processed while muted too, so the canceller stays converged.
                    {
                        let mut apm = apm.lock().unwrap();
                        let _ = apm.set_stream_delay_ms(delay_ms);
                        let _ = apm.process_stream(&mut chunk, RATE as i32, 1);
                    }
                    if flags.transmitting.load(Ordering::Relaxed) {
                        let _ = mic.send(chunk);
                    }
                }
            },
            |error| tracing::warn!(%error, "microphone stream"),
            None,
        )?;
        stream.play()?;
        streams.push(stream);
    }

    let out_channels = out_config.channels as usize;
    let mut far_end: Vec<i16> = Vec::with_capacity(CHUNK * 4);
    let stream = output.build_output_stream(
        &out_config,
        move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
            let ts = info.timestamp();
            let delay = ts.playback.duration_since(&ts.callback).unwrap_or_default();
            output_delay_ms.store(delay.as_millis() as i32, Ordering::Relaxed);
            let deafened = flags.deafened.load(Ordering::Relaxed);
            let mut mixer = mixer.lock().unwrap();
            for frame in data.chunks_mut(out_channels) {
                let mut sum = 0i32;
                for jitter in mixer.values_mut() {
                    // Start each track once 20 ms is buffered, and rebuffer
                    // after an underrun.
                    jitter.playing = jitter.playing || jitter.buf.len() >= 960;
                    match jitter.buf.pop_front() {
                        Some(sample) if jitter.playing => sum += sample as i32,
                        Some(sample) => jitter.buf.push_front(sample),
                        None => jitter.playing = false,
                    }
                }
                let sample = if deafened {
                    0
                } else {
                    sum.clamp(i16::MIN as i32, i16::MAX as i32) as i16
                };
                frame.fill(sample as f32 / i16::MAX as f32);
                far_end.push(sample);
            }
            drop(mixer);
            while far_end.len() >= CHUNK {
                let mut chunk: Vec<i16> = far_end.drain(..CHUNK).collect();
                let _ = apm
                    .lock()
                    .unwrap()
                    .process_reverse_stream(&mut chunk, RATE as i32, 1);
            }
        },
        |error| tracing::warn!(%error, "speaker stream"),
        None,
    )?;
    stream.play()?;
    streams.push(stream);
    Ok(streams)
}
