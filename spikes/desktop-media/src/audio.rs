//! Mic capture and speaker playback with cpal, with libwebrtc's audio processing
//! module (echo cancellation, noise suppression, gain control, high-pass) in
//! between, laid out like Zed's livekit client.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use futures::StreamExt;
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::native::apm::AudioProcessingModule;

use crate::Args;

pub const RATE: u32 = 48_000;
/// 10 ms of mono audio, the unit the APM and the audio sources work in.
pub const CHUNK: usize = 480;

#[derive(Default)]
struct Jitter {
    buf: VecDeque<i16>,
    playing: bool,
}

/// Remote audio waiting to be played, one queue per track.
type Mixer = Arc<Mutex<HashMap<TrackSid, Jitter>>>;

pub struct Audio {
    mixer: Mixer,
}

pub type PcmSender = tokio::sync::mpsc::UnboundedSender<Vec<i16>>;

/// Publishes an audio track fed with 10 ms mono chunks sent to the returned sender.
pub async fn publish_pcm(
    room: &Room,
    name: &str,
    source: TrackSource,
) -> Result<(PcmSender, TrackSid)> {
    let native = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 50);
    let track = LocalAudioTrack::create_audio_track(name, RtcAudioSource::Native(native.clone()));
    let publication = room
        .local_participant()
        .publish_track(
            LocalTrack::Audio(track),
            TrackPublishOptions {
                source,
                ..Default::default()
            },
        )
        .await?;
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
    Ok((tx, publication.sid()))
}

impl Audio {
    /// Starts mic capture and playback, and publishes the mic through the APM
    /// (`--no-apm` sends it raw, `--no-agc` turns off only gain control). `--publish-raw`
    /// also publishes the pre-APM mic as "mic-raw", for the echo measurement.
    pub async fn start(room: &Room, args: &Args) -> Result<Self> {
        let (apm, agc, publish_raw) = (args.apm, args.agc, args.publish_raw);
        let (mic_tx, _) = publish_pcm(room, "mic", TrackSource::Microphone).await?;
        let raw_tx = match publish_raw {
            true => Some(publish_pcm(room, "mic-raw", TrackSource::Unknown).await?.0),
            false => None,
        };
        let mixer = Mixer::default();
        let apm = apm.then(|| {
            Arc::new(Mutex::new(AudioProcessingModule::new(
                true, agc, true, true,
            )))
        });

        // cpal streams are not Send, so they live on their own thread for the life of the process.
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread_mixer = mixer.clone();
        std::thread::spawn(
            move || match run_devices(apm, mic_tx, raw_tx, thread_mixer) {
                Ok(streams) => {
                    let _ = ready_tx.send(Ok(()));
                    let _keep = streams;
                    loop {
                        std::thread::park();
                    }
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                }
            },
        );
        ready_rx.recv()??;
        Ok(Self { mixer })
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

fn config_48k(
    configs: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
) -> Result<cpal::StreamConfig> {
    configs
        .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
        .find(|c| c.min_sample_rate().0 <= RATE && c.max_sample_rate().0 >= RATE)
        .map(|c| c.with_sample_rate(cpal::SampleRate(RATE)).config())
        .ok_or_else(|| anyhow!("device has no 48 kHz f32 config"))
}

fn run_devices(
    apm: Option<Arc<Mutex<AudioProcessingModule>>>,
    mic_tx: PcmSender,
    raw_tx: Option<PcmSender>,
    mixer: Mixer,
) -> Result<(cpal::Stream, cpal::Stream)> {
    let host = cpal::default_host();
    let input = host.default_input_device().context("no input device")?;
    let output = host.default_output_device().context("no output device")?;
    let in_config = config_48k(input.supported_input_configs()?)?;
    let out_config = config_48k(output.supported_output_configs()?)?;
    println!(
        "AUDIO input={:?} ({} ch) output={:?} ({} ch) apm={}",
        input.name()?,
        in_config.channels,
        output.name()?,
        out_config.channels,
        apm.is_some()
    );

    // The APM needs the time from a sample being written for playback to its echo
    // reaching the capture callback. cpal reports both halves of it.
    let output_delay_ms = Arc::new(AtomicI32::new(0));
    let in_channels = in_config.channels as usize;
    let capture_apm = apm.clone();
    let capture_output_delay = output_delay_ms.clone();
    let mut pending: Vec<i16> = Vec::with_capacity(CHUNK * 4);
    let input_stream = input.build_input_stream(
        &in_config,
        move |data: &[f32], info: &cpal::InputCallbackInfo| {
            let ts = info.timestamp();
            let input_delay = ts.callback.duration_since(&ts.capture).unwrap_or_default();
            let delay_ms =
                input_delay.as_millis() as i32 + capture_output_delay.load(Ordering::Relaxed);
            for frame in data.chunks(in_channels) {
                let mono = frame.iter().sum::<f32>() / in_channels as f32;
                pending.push((mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
            }
            while pending.len() >= CHUNK {
                let mut chunk: Vec<i16> = pending.drain(..CHUNK).collect();
                if let Some(raw_tx) = &raw_tx {
                    let _ = raw_tx.send(chunk.clone());
                }
                if let Some(apm) = &capture_apm {
                    let mut apm = apm.lock().unwrap();
                    let _ = apm.set_stream_delay_ms(delay_ms);
                    let _ = apm.process_stream(&mut chunk, RATE as i32, 1);
                }
                let _ = mic_tx.send(chunk);
            }
        },
        |error| eprintln!("input stream error: {error}"),
        None,
    )?;

    let out_channels = out_config.channels as usize;
    let mut far_end: Vec<i16> = Vec::with_capacity(CHUNK * 4);
    let output_stream = output.build_output_stream(
        &out_config,
        move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
            let ts = info.timestamp();
            let delay = ts.playback.duration_since(&ts.callback).unwrap_or_default();
            output_delay_ms.store(delay.as_millis() as i32, Ordering::Relaxed);
            let mut mixer = mixer.lock().unwrap();
            for frame in data.chunks_mut(out_channels) {
                let mut sum = 0i32;
                for jitter in mixer.values_mut() {
                    // Start each track once 20 ms is buffered, and rebuffer after an underrun.
                    jitter.playing = jitter.playing || jitter.buf.len() >= 960;
                    match jitter.buf.pop_front() {
                        Some(sample) if jitter.playing => sum += sample as i32,
                        Some(sample) => jitter.buf.push_front(sample),
                        None => jitter.playing = false,
                    }
                }
                let sample = sum.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                frame.fill(sample as f32 / i16::MAX as f32);
                far_end.push(sample);
            }
            drop(mixer);
            while far_end.len() >= CHUNK {
                let mut chunk: Vec<i16> = far_end.drain(..CHUNK).collect();
                if let Some(apm) = &apm {
                    let _ = apm
                        .lock()
                        .unwrap()
                        .process_reverse_stream(&mut chunk, RATE as i32, 1);
                }
            }
        },
        |error| eprintln!("output stream error: {error}"),
        None,
    )?;

    input_stream.play()?;
    output_stream.play()?;
    Ok((input_stream, output_stream))
}
