//! Loopback echo measurement bot.
//!
//! The bot joins the room, stays silent for `SILENT_S`, then plays either a
//! speech recording on a loop (`--echo-file`, 48 kHz mono s16 WAV) or white-noise
//! bursts (300 ms on, 700 ms off). The app under test (run with `--publish-raw`)
//! plays it through the Mac's speakers and publishes its mic twice: "mic" after
//! the audio processing module and "mic-raw" before it. For each second the bot
//! logs the loudest 100 ms block of both tracks in dBFS. Room sound shows up in
//! both; echo shows up in "mic-raw" only, so raw minus processed is the echo
//! return loss enhancement (ERLE) the APM adds.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures::StreamExt;
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;

use crate::audio::{CHUNK, RATE};
use crate::{Args, room_options, token};

const SILENT_S: u64 = 15;
const PLAY_S: u64 = 45;

/// Per second: loudest 100 ms block of [processed, raw], in dBFS.
type Levels = Arc<Mutex<BTreeMap<u64, [f64; 2]>>>;

pub async fn run(args: Args) -> Result<()> {
    let (room, mut events) = Room::connect(
        &args.url,
        &token(&args.identity, &args.room),
        room_options(),
    )
    .await?;
    let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 50);
    room.local_participant()
        .publish_track(
            LocalTrack::Audio(LocalAudioTrack::create_audio_track(
                "test-signal",
                RtcAudioSource::Native(source.clone()),
            )),
            TrackPublishOptions {
                source: TrackSource::Microphone,
                ..Default::default()
            },
        )
        .await?;
    let speech: Option<Vec<i16>> = match &args.echo_file {
        Some(path) => {
            let wav = std::fs::read(path)?;
            let data = wav
                .windows(4)
                .position(|w| w == b"data")
                .expect("WAV has a data chunk")
                + 8;
            Some(
                wav[data..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| i16::from_le_bytes(b))
                    .collect(),
            )
        }
        None => None,
    };
    let signal = if speech.is_some() {
        "speech"
    } else {
        "noise bursts"
    };
    println!("ECHO bot joined; silent for {SILENT_S}s, then {signal} for {PLAY_S}s");

    let start = Instant::now();
    tokio::spawn(async move {
        let mut seed = 0x1234_5678u32;
        let mut chunk_index = 0u64;
        loop {
            let ms = chunk_index * 10;
            let playing = ms >= SILENT_S * 1000;
            let data: Vec<i16> = (0..CHUNK)
                .map(|i| match &speech {
                    Some(speech) if playing => {
                        speech[((ms - SILENT_S * 1000) as usize * 48 + i) % speech.len()]
                    }
                    None if playing && ms % 1000 < 300 => {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        ((seed >> 16) as i16) / 3
                    }
                    _ => 0,
                })
                .collect();
            let frame = AudioFrame {
                data: data.into(),
                sample_rate: RATE,
                num_channels: 1,
                samples_per_channel: CHUNK as u32,
            };
            // The source's 50 ms queue makes this await pace the loop at real time.
            let _ = source.capture_frame(&frame).await;
            chunk_index += 1;
        }
    });

    let levels = Levels::default();
    tokio::spawn({
        let levels = levels.clone();
        async move {
            while let Some(event) = events.recv().await {
                let RoomEvent::TrackSubscribed {
                    track: RemoteTrack::Audio(track),
                    ..
                } = event
                else {
                    continue;
                };
                let column = match track.name().as_str() {
                    "mic" => 0,
                    "mic-raw" => 1,
                    _ => continue,
                };
                println!("ECHO listening to {}", track.name());
                tokio::spawn(measure(track, column, start, levels.clone()));
            }
        }
    });

    tokio::time::sleep_until((start + Duration::from_secs(SILENT_S + PLAY_S)).into()).await;
    let levels = levels.lock().unwrap().clone();
    let (mut silent, mut playing) = (Vec::new(), Vec::new());
    for (&second, &[processed, raw]) in &levels {
        let phase = match second {
            s if s + 1 < SILENT_S => {
                silent.push([processed, raw]);
                "silent"
            }
            s if s > SILENT_S + 1 => {
                playing.push([processed, raw]);
                "playing"
            }
            _ => "switch",
        };
        println!(
            "ECHO t={second}s {phase} processed={processed:.1} raw={raw:.1} erle={:.1}",
            raw - processed
        );
    }
    let column = |rows: &[[f64; 2]], f: fn(&[f64; 2]) -> f64| {
        let mut values: Vec<f64> = rows.iter().map(f).collect();
        values.sort_by(f64::total_cmp);
        values
    };
    let pct = |v: &[f64], p: usize| v.get(v.len() * p / 100).copied().unwrap_or(f64::NAN);
    let raw_floor = pct(&column(&silent, |r| r[1]), 50);
    let processed_floor = pct(&column(&silent, |r| r[0]), 50);
    let raw_play = column(&playing, |r| r[1]);
    let processed_play = column(&playing, |r| r[0]);
    let erle = column(&playing, |r| r[1] - r[0]);
    println!(
        "ECHO RESULT signal={signal} raw: silent={raw_floor:.1} playing={:.1} (echo {:+.1} dB) | \
         processed: silent={processed_floor:.1} playing={:.1} p90={:.1} max={:.1} | \
         erle median={:.1} p10={:.1} min={:.1} | seconds={}",
        pct(&raw_play, 50),
        pct(&raw_play, 50) - raw_floor,
        pct(&processed_play, 50),
        pct(&processed_play, 90),
        processed_play.last().copied().unwrap_or(f64::NAN),
        pct(&erle, 50),
        pct(&erle, 10),
        erle.first().copied().unwrap_or(f64::NAN),
        playing.len(),
    );
    std::process::exit(0);
}

async fn measure(track: RemoteAudioTrack, column: usize, start: Instant, levels: Levels) {
    let mut stream = NativeAudioStream::new(track.rtc_track(), RATE as i32, 1);
    let (mut count, mut sum) = (0usize, 0f64);
    while let Some(frame) = stream.next().await {
        for &sample in frame.data.iter() {
            let x = sample as f64 / i16::MAX as f64;
            sum += x * x;
            count += 1;
            if count == RATE as usize / 10 {
                let db = 10.0 * (sum / count as f64).max(1e-10).log10();
                let second = start.elapsed().as_secs();
                let mut levels = levels.lock().unwrap();
                let row = levels.entry(second).or_insert([-100.0; 2]);
                row[column] = row[column].max(db);
                (count, sum) = (0, 0.0);
            }
        }
    }
}
