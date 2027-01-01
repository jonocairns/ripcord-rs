//! Mic capture and speaker playback with cpal. libwebrtc's audio processing
//! module (APM: echo cancellation, noise suppression, gain control,
//! high-pass) runs in between, laid out as in the media spike and Zed: cpal
//! runs on its own thread, mic chunks of 10 ms go through `process_stream`,
//! and everything played goes through `process_reverse_stream`. The stream
//! delay comes from cpal's capture and playback timestamps. The APM and the
//! tracks run at 48 kHz; a device without 48 kHz, such as a Bluetooth
//! headset's mic at 16 or 24 kHz, opens at its own rate and is resampled.
//!
//! `RIPCORD_FAKE_AUDIO=1` replaces the mic with a 440 Hz tone and plays
//! nothing, for the headless tests.

mod mic;

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use futures_util::{FutureExt as _, StreamExt};
use livekit::{
    prelude::*,
    webrtc::{
        audio_frame::AudioFrame,
        audio_source::{AudioSourceOptions, RtcAudioSource, native::NativeAudioSource},
        audio_stream::native::NativeAudioStream,
        native::{apm::AudioProcessingModule, audio_resampler::AudioResampler},
    },
};
use ripcord_client::diagnostics::{Reason, Stage};
use serde::{Deserialize, Serialize};

pub const RATE: u32 = 48_000;
/// 10 ms of mono audio, the unit the APM and the audio sources work in.
pub const CHUNK: usize = 480;

#[derive(Clone)]
pub struct PcmSender(NativeAudioSource);

impl PcmSender {
    pub fn send(&self, chunk: Vec<i16>) -> Result<()> {
        let frame = AudioFrame {
            data: chunk.into(),
            sample_rate: RATE,
            num_channels: 1,
            samples_per_channel: CHUNK as u32,
        };
        self.0
            .capture_frame(&frame)
            .now_or_never()
            .context("expected unbuffered audio")??;
        Ok(())
    }
}

/// A zero-length native queue delivers each 10 ms frame synchronously. The
/// only queue is upstream of the mute gate, where we can discard stale frames.
pub fn pcm_track(name: &str) -> (LocalAudioTrack, PcmSender) {
    let native = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 0);
    let track = LocalAudioTrack::create_audio_track(name, RtcAudioSource::Native(native.clone()));
    (track, PcmSender(native))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Processing {
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub automatic_gain_control: bool,
}

impl Default for Processing {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            noise_suppression: true,
            automatic_gain_control: true,
        }
    }
}

/// The chosen devices by name; `None` is the system default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    pub input: Option<String>,
    pub output: Option<String>,
    pub processing: Processing,
    pub advanced_noise_suppression: bool,
}

impl Devices {
    /// Device and gain edits resend the saved Advanced preference. After an
    /// overload, only re-enable it once the user has switched suppression off.
    pub(super) fn with_fallback(mut self, overloaded: &mut bool) -> Self {
        if !self.processing.noise_suppression || !self.advanced_noise_suppression {
            *overloaded = false;
        } else if *overloaded {
            self.advanced_noise_suppression = false;
        }
        self
    }
}

const TEST_INPUT: &str = "Synthetic microphone";
const TEST_OUTPUT: &str = "Synthetic headphones";

/// The input and output device names cpal can open.
pub fn list_devices() -> (Vec<String>, Vec<String>) {
    if std::env::var_os("RIPCORD_FAKE_AUDIO").is_some_and(|v| v == "1") {
        return (vec![TEST_INPUT.into()], vec![TEST_OUTPUT.into()]);
    }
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

/// A publication SID changes on reconnect. The publisher's identity and the
/// distinction between microphone and shared audio survive it.
#[derive(Clone)]
pub(crate) enum Channel {
    Master,
    Voice(String),
    Stream(String),
}

impl Channel {
    pub(super) fn remote(identity: String, source: TrackSource) -> Self {
        match source {
            TrackSource::ScreenshareAudio => Self::Stream(identity),
            _ => Self::Voice(identity),
        }
    }

    pub(crate) fn max(&self) -> u8 {
        if matches!(self, Self::Voice(_)) {
            200
        } else {
            100
        }
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Level {
    pub percent: u8,
    pub muted: bool,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            percent: 100,
            muted: false,
        }
    }
}

impl Level {
    pub(crate) fn gain(self) -> u8 {
        if self.muted { 0 } else { self.percent }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Mix {
    master: Level,
    voices: HashMap<String, Level>,
    streams: HashMap<String, Level>,
}

impl Mix {
    pub(crate) fn level(&self, channel: &Channel) -> Level {
        let mut level = match channel {
            Channel::Master => self.master,
            Channel::Voice(id) => self.voices.get(id).copied().unwrap_or_default(),
            Channel::Stream(id) => self.streams.get(id).copied().unwrap_or_default(),
        };
        level.percent = level.percent.min(channel.max());
        level
    }

    pub(crate) fn set(&mut self, channel: &Channel, level: Level) {
        match channel {
            Channel::Master => self.master = level,
            Channel::Voice(id) => {
                self.voices.insert(id.clone(), level);
            }
            Channel::Stream(id) => {
                self.streams.insert(id.clone(), level);
            }
        }
    }
}

struct Jitter {
    channel: Channel,
    buf: VecDeque<i16>,
    playing: bool,
    decoded: u64,
    played: u64,
}

/// The (input, output) device names a set of streams opened.
type Names = (Option<String>, Option<String>);

/// Remote audio waiting to be played, one queue per track.
type Mixer = Arc<Mutex<HashMap<TrackSid, Jitter>>>;

/// Mono 48 kHz effects. Overlay rather than append so a burst never queues
/// more than the longest clip. Decode on the sound thread, not in cpal.
#[derive(Clone, Default)]
pub(crate) struct Effects(Arc<Mutex<VecDeque<i32>>>);

impl Effects {
    pub fn add(&self, clip: impl rodio::Source + 'static) {
        let samples: Vec<_> = rodio::source::UniformSourceIterator::new(clip, 1, RATE)
            .map(|s| (s * i16::MAX as f32) as i32)
            .collect();
        let mut queue = self.0.lock().unwrap();
        if queue.len() < samples.len() {
            queue.resize(samples.len(), 0);
        }
        for (out, sample) in queue.iter_mut().zip(samples) {
            *out += sample;
        }
    }
}

#[derive(Default)]
struct Flags {
    effects: Effects,
    input_lost: AtomicBool,
    levels: Arc<Mutex<Mix>>,
    /// Silences remote tracks, not local effects.
    deafened: Arc<AtomicBool>,
}

/// Ten-millisecond chunks at the fake speakers, after jitter buffering,
/// mixing and deafen. `loud` excludes comfort noise and silence.
#[derive(Default, Debug, Copy, Clone)]
pub struct Playback {
    pub chunks: u64,
    pub nonzero: u64,
    pub loud: u64,
    /// Fake microphone chunks handed to WebRTC, before network and playout buffering.
    pub mic_sent: u64,
}

#[derive(Clone)]
pub(super) enum MicTarget {
    Call(PcmSender),
    Monitor,
}

pub struct Audio {
    mixer: Mixer,
    flags: Arc<Flags>,
    /// A local test never owns a track. Listen-only calls have no mic.
    mic: Option<MicTarget>,
    gate: Arc<Mutex<mic::Gate>>,
    pub(super) filter_failed: bool,
    fake: Option<Arc<Mutex<Playback>>>,
    /// Signalled when a stream fails, such as when its device goes away.
    lost: Arc<tokio::sync::Notify>,
    /// The devices open now.
    opened: Names,
    /// Dropping it stops the device thread or the tone.
    _running: std::sync::mpsc::Sender<()>,
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.set_transmitting(None);
    }
}

/// The settings page owns the only sender. Closing it stops both devices;
/// rapid edits during a slow open coalesce to the most recent selection.
pub(crate) async fn monitor(
    mut settings: tokio::sync::watch::Receiver<Devices>,
    levels: Arc<Mutex<Mix>>,
    playback: Arc<Mutex<Playback>>,
    problems: &tokio::sync::mpsc::Sender<String>,
) -> Result<()> {
    let mut overloaded = false;
    loop {
        if settings.has_changed().is_err() {
            return Ok(());
        }
        let devices = settings
            .borrow_and_update()
            .clone()
            .with_fallback(&mut overloaded);
        let requested = devices.clone();
        let levels = levels.clone();
        let playback = playback.clone();
        let opened = tokio::task::spawn_blocking(move || {
            Audio::start(
                Some(MicTarget::Monitor),
                &requested,
                Default::default(),
                playback,
                Effects::default(),
                levels,
                Default::default(),
            )
        })
        .await?;
        // Never open the gate for a cancelled or superseded test.
        match settings.has_changed() {
            Err(_) => return Ok(()),
            Ok(true) => continue,
            Ok(false) => {}
        }
        let audio = opened?;
        anyhow::ensure!(
            (devices.input.is_none() || devices.input == audio.opened.0)
                && (devices.output.is_none() || devices.output == audio.opened.1),
            "Select a connected microphone and speaker."
        );
        if audio.filter_failed {
            let _ = problems.try_send(
                "Advanced noise suppression couldn't start. Testing with standard suppression."
                    .into(),
            );
        }
        let permit = tokio::sync::watch::Sender::new(());
        audio.set_transmitting(Some(permit.subscribe()));
        loop {
            tokio::select! {
                changed = settings.changed() => {
                    if changed.is_err() { return Ok(()); }
                    break;
                }
                _ = audio.lost.notified() => anyhow::bail!("Audio device disconnected."),
                _ = tokio::time::sleep(Duration::from_secs(2)) => {
                    if audio.filter_overloaded() {
                        overloaded = true;
                        let _ = problems.try_send("Advanced noise suppression couldn't keep up. Testing with standard suppression.".into());
                        break;
                    }
                    anyhow::ensure!(!audio.default_changed(&devices), "The default audio device changed. Restart the test.");
                }
            }
        }
    }
}

impl Audio {
    /// Opens the devices: the mic only when `mic` is set, the speakers always.
    /// A stream that fails later signals `lost`.
    pub(super) fn start(
        mic: Option<MicTarget>,
        devices: &Devices,
        lost: Arc<tokio::sync::Notify>,
        playback: Arc<Mutex<Playback>>,
        effects: Effects,
        levels: Arc<Mutex<Mix>>,
        deafened: Arc<AtomicBool>,
    ) -> Result<Audio> {
        let fake = std::env::var_os("RIPCORD_FAKE_AUDIO").is_some_and(|v| v == "1");
        let (running, stop) = std::sync::mpsc::channel();
        let mut audio = Audio {
            mixer: Mixer::default(),
            flags: Arc::new(Flags {
                effects,
                levels,
                deafened,
                ..Default::default()
            }),
            mic,
            gate: Default::default(),
            filter_failed: false,
            fake: fake.then_some(playback),
            lost,
            opened: (None, None),
            _running: running,
        };
        audio.opened = audio.open(devices, stop)?;
        Ok(audio)
    }

    /// Reopens on other devices, or the same ones after a failure. The old
    /// streams close first; the mixer, and the tracks playing into it, stay.
    pub fn set_devices(&mut self, devices: &Devices) -> Result<()> {
        self.set_transmitting(None);
        self.gate = Default::default();
        let (running, stop) = std::sync::mpsc::channel();
        self._running = running;
        // After a failure nothing is open, so a device appearing counts as a
        // change in `default_changed`.
        self.opened = (None, None);
        self.opened = self.open(devices, stop)?;
        Ok(())
    }

    /// Whether a device left on the system default is no longer the default.
    pub fn default_changed(&self, devices: &Devices) -> bool {
        if self.fake.is_some() {
            return false;
        }
        let host = cpal::default_host();
        let name = |device: Option<cpal::Device>| device.and_then(|d| d.name().ok());
        (devices.output.is_none() && name(host.default_output_device()) != self.opened.1)
            || (devices.input.is_none()
                && self.mic.is_some()
                && name(host.default_input_device()) != self.opened.0)
    }

    /// Opens the streams, returning the device names.
    fn open(&mut self, devices: &Devices, stop: std::sync::mpsc::Receiver<()>) -> Result<Names> {
        self.filter_failed = false;
        // Don't load the model on every retry while a device is unavailable.
        let (tx, rx) = std::sync::mpsc::sync_channel(5);
        let names = self.open_streams(devices, self.mic.as_ref().map(|_| tx), stop)?;
        if let Some(target) = self.mic.clone() {
            let advanced =
                devices.processing.noise_suppression && devices.advanced_noise_suppression;
            let filter = if advanced {
                mic::load_filter()
                    .inspect_err(|error| tracing::warn!(%error, "loading DPDFNet"))
                    .ok()
            } else {
                None
            };
            self.filter_failed = advanced && filter.is_none();
            let local = self.flags.effects.clone();
            let fake = self.fake.clone();
            mic::start(
                self.gate.clone(),
                rx,
                devices.processing,
                filter,
                move |chunk| {
                    match &target {
                        MicTarget::Call(sender) => {
                            if sender.send(chunk).is_ok()
                                && let Some(meter) = &fake
                            {
                                meter.lock().unwrap().mic_sent += 1;
                            }
                        }
                        MicTarget::Monitor => {
                            // A test owns a private effects queue, mixed at master volume.
                            // Discard old audio if playback falls behind by 50 ms.
                            let mut queue = local.0.lock().unwrap();
                            if queue.len() >= 5 * CHUNK {
                                queue.drain(..CHUNK);
                            }
                            queue.extend(chunk.into_iter().map(i32::from));
                        }
                    }
                },
            )
            .context(InputOpen)?;
        }
        Ok(names)
    }

    pub(super) fn filter_overloaded(&self) -> bool {
        self.gate.lock().unwrap().overloaded()
    }

    pub(super) fn input_lost(&self) -> bool {
        self.flags.input_lost.swap(false, Ordering::Relaxed)
    }

    pub(super) fn silenced(&self, channel: &Channel) -> bool {
        let mix = self.flags.levels.lock().unwrap();
        self.flags.deafened.load(Ordering::Relaxed)
            || mix.master.gain() == 0
            || mix.level(channel).gain() == 0
    }

    pub(super) fn progress(&self, sid: &TrackSid) -> (u64, u64) {
        self.mixer
            .lock()
            .unwrap()
            .get(sid)
            .map_or((0, 0), |j| (j.decoded, j.played))
    }

    pub(super) fn device_result(&self, devices: &Devices, input: bool) -> Reason {
        let (requested, opened) = if input {
            (&devices.input, &self.opened.0)
        } else {
            (&devices.output, &self.opened.1)
        };
        if requested.is_some() && requested != opened || input && self.filter_failed {
            Reason::DeviceFallback
        } else {
            Reason::Ok
        }
    }

    fn open_streams(
        &self,
        devices: &Devices,
        mic: Option<mic::Input>,
        stop: std::sync::mpsc::Receiver<()>,
    ) -> Result<Names> {
        let gate = self.gate.clone();
        if let Some(playback) = &self.fake {
            spawn_fake_devices(
                mic,
                matches!(self.mic, Some(MicTarget::Monitor)),
                gate,
                self.flags.clone(),
                self.mixer.clone(),
                playback.clone(),
                stop,
            );
            return Ok((Some(TEST_INPUT.into()), Some(TEST_OUTPUT.into())));
        }
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (devices, mixer, flags, lost) = (
            devices.clone(),
            self.mixer.clone(),
            self.flags.clone(),
            self.lost.clone(),
        );
        // cpal streams are not Send, so they live on their own thread until
        // the stop sender drops.
        std::thread::Builder::new()
            .name("ripcord-audio".into())
            .spawn(
                move || match run_devices(&devices, mic, gate, mixer, flags, lost) {
                    Ok((streams, names)) => {
                        let _ = ready_tx.send(Ok(names));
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

    pub(super) fn set_transmitting(&self, permit: Option<tokio::sync::watch::Receiver<()>>) {
        self.gate.lock().unwrap().set(permit);
    }

    /// Plays a subscribed remote audio track until it ends or the returned
    /// handle aborts it.
    pub(super) fn play(
        &self,
        track: RemoteAudioTrack,
        channel: Channel,
    ) -> tokio::task::AbortHandle {
        let mixer = self.mixer.clone();
        let sid = track.sid();
        mixer.lock().unwrap().insert(
            sid.clone(),
            Jitter {
                channel,
                buf: VecDeque::new(),
                playing: false,
                decoded: 0,
                played: 0,
            },
        );
        let task = tokio::spawn(async move {
            let mut stream = NativeAudioStream::new(track.rtc_track(), RATE as i32, 1);
            while let Some(frame) = stream.next().await {
                let mut mixer = mixer.lock().unwrap();
                let Some(jitter) = mixer.get_mut(&sid) else {
                    return;
                };
                let queue = &mut jitter.buf;
                queue.extend(frame.data.iter());
                jitter.decoded += frame.data.len() as u64;
                // Bound latency: keep at most 100 ms queued.
                if queue.len() > RATE as usize / 10 {
                    let excess = queue.len() - RATE as usize / 25;
                    queue.drain(..excess);
                }
            }
            mixer.lock().unwrap().remove(&sid);
        });
        task.abort_handle()
    }

    /// Drops what is queued for a track that was aborted.
    pub fn forget(&self, sid: &TrackSid) {
        self.mixer.lock().unwrap().remove(sid);
    }
}

/// A 440 Hz tone in place of the mic, and a metered speaker sink.
fn spawn_fake_devices(
    mic: Option<mic::Input>,
    monitor: bool,
    gate: Arc<Mutex<mic::Gate>>,
    flags: Arc<Flags>,
    mixer: Mixer,
    playback: Arc<Mutex<Playback>>,
    stop: std::sync::mpsc::Receiver<()>,
) {
    tokio::spawn(async move {
        // The test must exercise the capture APM. Call fixtures inject a
        // steady post-APM tone so echo from a peer cannot cancel the fixture.
        let mut capture = mic
            .as_ref()
            .filter(|_| monitor)
            .map(|tx| mic::capture(tx.clone(), gate.clone(), RATE, 1));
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
            let output = mix(&mixer, &flags);
            let peak = output.iter().map(|s| s.saturating_abs()).max().unwrap();
            {
                let mut meter = playback.lock().unwrap();
                meter.chunks += 1;
                meter.nonzero += u64::from(peak != 0);
                meter.loud += u64::from(peak > 1000);
            }
            let Some(mic) = &mic else { continue };
            let chunk: Vec<i16> = (0..CHUNK)
                .map(|_| {
                    phase += step;
                    (phase.sin() * 8000.0) as i16
                })
                .collect();
            if let Some(capture) = &mut capture {
                gate.lock().unwrap().render(&output);
                let tone = std::array::from_fn::<_, CHUNK, _>(|i| chunk[i] as f32 / 32768.);
                capture(&tone, 10);
            } else {
                let mut gate = gate.lock().unwrap();
                if let Some(generation) = gate.current() {
                    gate.enqueue(mic, generation, chunk);
                }
            }
        }
    });
}

/// 48 kHz float when the device offers it, otherwise its default format,
/// which the streams resample.
fn stream_config(
    mut configs: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
    default: cpal::SupportedStreamConfig,
) -> Result<cpal::StreamConfig> {
    let at_48k = configs.find(|c| {
        c.sample_format() == cpal::SampleFormat::F32
            && c.min_sample_rate().0 <= RATE
            && c.max_sample_rate().0 >= RATE
    });
    if let Some(config) = at_48k {
        return Ok(config.with_sample_rate(cpal::SampleRate(RATE)).config());
    }
    anyhow::ensure!(
        default.sample_format() == cpal::SampleFormat::F32,
        "the device has no float format"
    );
    Ok(default.config())
}

/// Converts 10 ms mono chunks from one sample rate to another.
struct Resample {
    from: u32,
    to: u32,
    resampler: AudioResampler,
}

impl Resample {
    fn new(from: u32, to: u32) -> Resample {
        Resample {
            from,
            to,
            resampler: AudioResampler::default(),
        }
    }

    /// Samples in 10 ms at the source rate.
    fn chunk(&self) -> usize {
        self.from as usize / 100
    }

    fn convert(&mut self, chunk: &[i16]) -> Vec<i16> {
        if self.from == self.to {
            return chunk.to_vec();
        }
        self.resampler
            .remix_and_resample(chunk, self.chunk() as u32, 1, self.from, 1, self.to)
            .to_vec()
    }
}

/// The same 10 ms go to the speakers and the echo canceller's reference.
fn mix(mixer: &Mixer, flags: &Flags) -> Vec<i16> {
    let mut mixer = mixer.lock().unwrap();
    let deafened = flags.deafened.load(Ordering::Relaxed);
    let levels = flags.levels.lock().unwrap();
    let master = i64::from(levels.level(&Channel::Master).gain());
    // Sum in hundredths of a sample. Apply master before the only clip,
    // so a boosted voice still has headroom when listening quietly.
    let mut sum = [0i64; CHUNK];
    for jitter in mixer.values_mut() {
        if !jitter.playing && jitter.buf.len() < 2 * CHUNK {
            continue;
        }
        let gain = if deafened {
            0
        } else {
            levels.level(&jitter.channel).gain()
        };
        // Drain even a silent track so unmuting never replays old audio.
        let count = jitter.buf.len().min(CHUNK);
        jitter.playing = count == CHUNK;
        for (out, sample) in sum.iter_mut().zip(jitter.buf.drain(..count)) {
            *out += i64::from(sample) * i64::from(gain);
        }
        // Draining a muted track keeps it current, but is not playout.
        if count > 0 && gain > 0 && master > 0 {
            jitter.played = jitter.decoded - jitter.buf.len() as u64;
        }
    }
    drop(levels);
    let mut effects = flags.effects.0.lock().unwrap();
    sum.into_iter()
        .map(|remote| {
            let effect = i64::from(effects.pop_front().unwrap_or_default());
            let sample = (remote + effect * 100) * master / 10_000;
            sample.clamp(i16::MIN as i64, i16::MAX as i64) as i16
        })
        .collect()
}

/// The device called `name`, or the default when it is unset or gone.
pub(crate) fn pick(
    devices: Result<impl Iterator<Item = cpal::Device>, cpal::DevicesError>,
    name: &Option<String>,
    default: Option<cpal::Device>,
) -> Option<cpal::Device> {
    let named = name
        .as_ref()
        .and_then(|name| devices.ok()?.find(|d| d.name().is_ok_and(|n| n == *name)));
    named.or(default)
}

#[derive(Debug)]
struct InputOpen;

impl std::fmt::Display for InputOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("opening the microphone")
    }
}

pub(super) fn failure(error: &anyhow::Error) -> (Stage, Reason) {
    if error.is::<InputOpen>() {
        (Stage::Input, Reason::InputUnavailable)
    } else {
        (Stage::Output, Reason::OutputUnavailable)
    }
}

fn run_devices(
    devices: &Devices,
    mic: Option<mic::Input>,
    gate: Arc<Mutex<mic::Gate>>,
    mixer: Mixer,
    flags: Arc<Flags>,
    lost: Arc<tokio::sync::Notify>,
) -> Result<(Vec<cpal::Stream>, Names)> {
    let host = cpal::default_host();
    let output = pick(
        host.output_devices(),
        &devices.output,
        host.default_output_device(),
    )
    .context("no speakers or headphones are connected")?;
    let out_config = stream_config(
        output.supported_output_configs()?,
        output.default_output_config()?,
    )?;
    let mut streams = Vec::new();
    let mut input_name = None;

    // The APM needs the time from a sample being written for playback to its
    // echo reaching the capture callback. cpal reports both halves of it.
    let output_delay_ms = Arc::new(AtomicI32::new(0));

    if let Some(mic) = mic {
        (|| -> Result<()> {
            let input = pick(
                host.input_devices(),
                &devices.input,
                host.default_input_device(),
            )
            .context("no microphone is connected")?;
            let in_config = stream_config(
                input.supported_input_configs()?,
                input.default_input_config()?,
            )?;
            input_name = input.name().ok();
            let mut capture = mic::capture(
                mic,
                gate.clone(),
                in_config.sample_rate.0,
                in_config.channels as usize,
            );
            let output_delay_ms = output_delay_ms.clone();
            let lost = lost.clone();
            let flags = flags.clone();
            let stream = input.build_input_stream(
                &in_config,
                move |data: &[f32], info: &cpal::InputCallbackInfo| {
                    let ts = info.timestamp();
                    let input_delay = ts.callback.duration_since(&ts.capture).unwrap_or_default();
                    let delay_ms =
                        input_delay.as_millis() as i32 + output_delay_ms.load(Ordering::Relaxed);
                    capture(data, delay_ms);
                },
                move |_| {
                    flags.input_lost.store(true, Ordering::Relaxed);
                    lost.notify_one();
                },
                None,
            )?;
            stream.play()?;
            streams.push(stream);
            Ok(())
        })()
        .context(InputOpen)?;
    }

    let out_channels = out_config.channels as usize;
    let mut from_48k = Resample::new(RATE, out_config.sample_rate.0);
    // Mixed audio at the device's rate, waiting to be played.
    let mut ready: VecDeque<i16> = VecDeque::with_capacity(CHUNK * 2);
    let output_flags = flags.clone();
    let stream = output.build_output_stream(
        &out_config,
        move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
            let ts = info.timestamp();
            let delay = ts.playback.duration_since(&ts.callback).unwrap_or_default();
            output_delay_ms.store(delay.as_millis() as i32, Ordering::Relaxed);
            for frame in data.chunks_mut(out_channels) {
                if ready.is_empty() {
                    let chunk = mix(&mixer, &flags);
                    gate.lock().unwrap().render(&chunk);
                    ready.extend(from_48k.convert(&chunk));
                }
                let sample = ready.pop_front().unwrap_or(0);
                frame.fill(sample as f32 / i16::MAX as f32);
            }
        },
        move |_| {
            output_flags.input_lost.store(false, Ordering::Relaxed);
            lost.notify_one();
        },
        None,
    )?;
    stream.play()?;
    streams.push(stream);
    Ok((streams, (input_name, output.name().ok())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overload_fallback_survives_unrelated_edits_until_suppression_is_toggled() {
        let mut overloaded = true;
        let mut saved = Devices {
            advanced_noise_suppression: true,
            ..Default::default()
        };
        saved.processing.automatic_gain_control = false;
        saved.processing.echo_cancellation = false;
        saved.input = Some(TEST_INPUT.into());
        let actual = saved.clone().with_fallback(&mut overloaded);
        assert!(!actual.advanced_noise_suppression);
        assert_eq!(actual.processing, saved.processing);
        assert_eq!(actual.input, saved.input);
        saved.processing.noise_suppression = false;
        saved.clone().with_fallback(&mut overloaded);
        saved.processing.noise_suppression = true;
        assert!(
            saved
                .with_fallback(&mut overloaded)
                .advanced_noise_suppression
        );
    }

    #[test]
    fn silent_drains_and_empty_callbacks_do_not_advance_playout() {
        let flags = Flags::default();
        let mixer = Mixer::default();
        let sid = TrackSid::try_from("TR_mic".to_owned()).unwrap();
        let voice = Channel::Voice("alex".into());
        mixer.lock().unwrap().insert(
            sid.clone(),
            Jitter {
                channel: voice.clone(),
                buf: vec![1000; 5 * CHUNK].into(),
                playing: false,
                decoded: (5 * CHUNK) as u64,
                played: 0,
            },
        );
        let played = || mixer.lock().unwrap()[&sid].played;
        let zero = Level {
            percent: 0,
            muted: false,
        };
        flags.levels.lock().unwrap().set(&voice, zero);
        assert_eq!(mix(&mixer, &flags), vec![0; CHUNK]);
        flags.levels.lock().unwrap().set(&voice, Level::default());
        flags.levels.lock().unwrap().set(&Channel::Master, zero);
        assert_eq!(mix(&mixer, &flags), vec![0; CHUNK]);
        flags
            .levels
            .lock()
            .unwrap()
            .set(&Channel::Master, Level::default());
        flags.deafened.store(true, Ordering::Relaxed);
        assert_eq!(mix(&mixer, &flags), vec![0; CHUNK]);
        assert_eq!(played(), 0);
        flags.deafened.store(false, Ordering::Relaxed);
        assert_eq!(mix(&mixer, &flags), vec![1000; CHUNK]);
        assert_eq!(played(), (4 * CHUNK) as u64);
        flags.levels.lock().unwrap().set(
            &voice,
            Level {
                muted: true,
                ..Level::default()
            },
        );
        assert_eq!(mix(&mixer, &flags), vec![0; CHUNK]);
        flags.levels.lock().unwrap().set(&voice, Level::default());
        assert_eq!(mix(&mixer, &flags), vec![0; CHUNK]);
        assert_eq!(played(), (4 * CHUNK) as u64);
    }

    #[test]
    fn master_scales_the_combined_mix_before_clipping_and_muted_tracks_keep_up() {
        let flags = Flags::default();
        let mixer = Mixer::default();
        let voice = Channel::Voice("alex".into());
        let stream = Channel::Stream("alex".into());
        for (sid, channel, sample) in [
            ("TR_mic", voice.clone(), 20_000),
            ("TR_game", stream.clone(), 8_000),
            ("TR_other", Channel::Voice("sam".into()), -4_000),
        ] {
            mixer.lock().unwrap().insert(
                TrackSid::try_from(sid.to_owned()).unwrap(),
                Jitter {
                    channel,
                    buf: vec![sample; 6 * CHUNK].into(),
                    playing: false,
                    decoded: (6 * CHUNK) as u64,
                    played: 0,
                },
            );
        }
        let set = |key, percent, muted| {
            flags
                .levels
                .lock()
                .unwrap()
                .set(key, Level { percent, muted });
        };
        set(&voice, 200, false);
        set(&stream, 25, false);
        set(&Channel::Master, 50, false);
        flags.effects.0.lock().unwrap().extend(vec![2_000; CHUNK]);
        assert_eq!(mix(&mixer, &flags), vec![20_000; CHUNK]);
        set(&voice, 200, true);
        assert_eq!(mix(&mixer, &flags), vec![-1_000; CHUNK]);
        set(&stream, 25, true);
        assert_eq!(mix(&mixer, &flags), vec![-2_000; CHUNK]);
        set(&voice, 200, false);
        assert_eq!(mix(&mixer, &flags), vec![18_000; CHUNK]);
        set(&Channel::Master, 100, true);
        flags.effects.0.lock().unwrap().extend(vec![2_000; CHUNK]);
        assert_eq!(mix(&mixer, &flags), vec![0; CHUNK]);
        set(&Channel::Master, 100, false);
        assert_eq!(mix(&mixer, &flags), vec![i16::MAX; CHUNK]);
        assert_eq!(mix(&mixer, &flags), vec![0; CHUNK]);
    }

    #[test]
    fn effects_reach_the_speaker_and_echo_mix_even_when_deafened() {
        let flags = Flags::default();
        let mixer = Mixer::default();
        for deafened in [false, true] {
            flags.deafened.store(deafened, Ordering::Relaxed);
            flags
                .effects
                .add(rodio::buffer::SamplesBuffer::new(1, RATE, vec![0.5; CHUNK]));
            assert_eq!(mix(&mixer, &flags), vec![16383; CHUNK]);
            assert_eq!(mix(&mixer, &flags), vec![0; CHUNK]);
        }
    }

    /// Zero crossings in `samples`, which is twice the cycles of a tone.
    fn crossings(samples: &[i16]) -> usize {
        samples
            .windows(2)
            .filter(|w| (w[0] < 0) != (w[1] < 0))
            .count()
    }

    fn tone(rate: u32, hz: f64, chunks: usize) -> Vec<Vec<i16>> {
        let step = std::f64::consts::TAU * hz / rate as f64;
        let n = rate as usize / 100;
        (0..chunks)
            .map(|c| {
                (0..n)
                    .map(|i| (((c * n + i) as f64 * step).sin() * 10_000.0) as i16)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_24_khz_mic_and_16_khz_speakers_resample_to_and_from_48_khz() {
        // A 24 kHz mic's 10 ms chunks become 480 samples at 48 kHz, with the
        // tone's pitch and level kept: 1 kHz crosses zero 20 times per 10 ms.
        let mut up = Resample::new(24_000, RATE);
        assert_eq!(up.chunk(), 240);
        let out: Vec<Vec<i16>> = tone(24_000, 1000.0, 10)
            .iter()
            .map(|c| up.convert(c))
            .collect();
        assert!(out.iter().all(|c| c.len() == CHUNK));
        let settled = out[5..].concat();
        let per_chunk = crossings(&settled) as f64 / 5.0;
        assert!((19.0..=21.0).contains(&per_chunk), "{per_chunk} crossings");
        let peak = settled.iter().map(|s| s.saturating_abs()).max().unwrap();
        assert!((9_000..=11_000).contains(&peak), "peak {peak}");

        // The 48 kHz mix becomes 160 samples per 10 ms for 16 kHz speakers.
        let mut down = Resample::new(RATE, 16_000);
        let out: Vec<Vec<i16>> = tone(RATE, 1000.0, 10)
            .iter()
            .map(|c| down.convert(c))
            .collect();
        assert!(out.iter().all(|c| c.len() == 160));
        let per_chunk = crossings(&out[5..].concat()) as f64 / 5.0;
        assert!((19.0..=21.0).contains(&per_chunk), "{per_chunk} crossings");
    }

    #[test]
    fn devices_without_48_khz_open_at_their_default_rate() {
        use cpal::{SampleFormat::F32, SampleRate, SupportedBufferSize::Unknown};
        let range = |min, max| {
            cpal::SupportedStreamConfigRange::new(1, SampleRate(min), SampleRate(max), Unknown, F32)
        };
        let default = |rate| cpal::SupportedStreamConfig::new(1, SampleRate(rate), Unknown, F32);
        // A headset mic offering only 16 and 24 kHz opens at its default.
        let headset = stream_config(
            [range(16_000, 16_000), range(24_000, 24_000)].into_iter(),
            default(24_000),
        )
        .unwrap();
        assert_eq!(headset.sample_rate.0, 24_000);
        // A device whose range covers 48 kHz opens at 48 kHz, whatever its
        // default.
        let wide = stream_config([range(8_000, 96_000)].into_iter(), default(44_100)).unwrap();
        assert_eq!(wide.sample_rate.0, RATE);
    }
}
