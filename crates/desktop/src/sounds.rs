//! Short effects use the selected speakers even outside a call. Keep device
//! setup off GPUI and release the stream after the last clip finishes.
use std::{
    io::Cursor,
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::Duration,
};

use cpal::traits::HostTrait;
use ripcord_client::Sound;
use rodio::{Decoder, OutputStreamBuilder, Source};

use crate::media::audio::{Channel, Effects, Mix};

type Request = (Sound, Option<String>, Option<Effects>, Arc<Mutex<Mix>>);

pub fn play(sound: Sound, output: Option<String>, effects: Option<Effects>, mix: Arc<Mutex<Mix>>) {
    static PLAYER: OnceLock<mpsc::SyncSender<Request>> = OnceLock::new();
    let player = PLAYER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(8);
        std::thread::spawn(move || run(rx));
        tx
    });
    let _ = player.try_send((sound, output, effects, mix));
}

// In a call, the speaker mix already applies master to the effects queue.
fn standalone(clip: impl Source, mix: Arc<Mutex<Mix>>) -> impl Source {
    clip.amplify(1.)
        .periodic_access(Duration::from_millis(10), move |clip| {
            let master = mix.lock().unwrap().level(&Channel::Master);
            clip.set_factor(f32::from(master.gain()) / 100.);
        })
}

fn run(rx: mpsc::Receiver<Request>) {
    let mut stream = None;
    let mut selected = None;
    loop {
        let (sound, output, effects, mix) = match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(request) => request,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                stream = None;
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let Ok(clip) = Decoder::try_from(Cursor::new(sound.mp3())) else {
            continue;
        };
        let clip = clip.amplify(0.8);
        if let Some(effects) = effects {
            effects.add(clip);
            continue;
        }
        if stream.is_none() || selected != output {
            let host = cpal::default_host();
            let Some(device) = crate::media::audio::pick(
                host.output_devices(),
                &output,
                host.default_output_device(),
            ) else {
                continue;
            };
            let Ok(mut opened) =
                OutputStreamBuilder::from_device(device).and_then(|b| b.open_stream_or_fallback())
            else {
                continue;
            };
            opened.log_on_drop(false);
            stream = Some(opened);
            selected = output;
        }
        stream.as_ref().unwrap().mixer().add(standalone(clip, mix));
    }
}

#[test]
fn master_changes_during_an_out_of_call_sound() {
    use crate::media::audio::{CHUNK, Level, RATE};
    let mix = Arc::new(Mutex::new(Mix::default()));
    let mut samples = standalone(
        rodio::buffer::SamplesBuffer::new(1, RATE, vec![0.5; 3 * CHUNK]),
        mix.clone(),
    );
    for (percent, expected) in [(100, 0.5), (25, 0.125), (0, 0.)] {
        mix.lock().unwrap().set(
            &Channel::Master,
            Level {
                percent,
                muted: false,
            },
        );
        assert_eq!(
            samples.by_ref().take(CHUNK).collect::<Vec<_>>(),
            vec![expected; CHUNK]
        );
    }
}

#[test]
fn original_clips_decode_to_audible_samples() {
    use Sound::*;
    for sound in [
        Message,
        Disconnect,
        Join,
        Leave,
        Mute,
        Unmute,
        Deafen,
        Undeafen,
        StreamStarted,
        StreamEnded,
        ViewerJoined,
        ViewerLeft,
    ] {
        let mut clip = Decoder::try_from(Cursor::new(sound.mp3())).unwrap();
        assert!(clip.any(|s| s.abs() > 0.01), "{sound:?}");
    }
}
