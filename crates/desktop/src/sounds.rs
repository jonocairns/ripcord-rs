//! Short effects use the selected speakers even outside a call. Keep device
//! setup off GPUI and release the stream after the last clip finishes.
use std::{
    io::Cursor,
    sync::{OnceLock, mpsc},
    time::Duration,
};

use cpal::traits::HostTrait;
use ripcord_client::Sound;
use rodio::{Decoder, OutputStreamBuilder, Source};

use crate::media::audio::Effects;

type Request = (Sound, Option<String>, Option<Effects>);

pub fn play(sound: Sound, output: Option<String>, effects: Option<Effects>) {
    static PLAYER: OnceLock<mpsc::SyncSender<Request>> = OnceLock::new();
    let player = PLAYER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(8);
        std::thread::spawn(move || run(rx));
        tx
    });
    let _ = player.try_send((sound, output, effects));
}

fn run(rx: mpsc::Receiver<Request>) {
    let mut stream = None;
    let mut selected = None;
    loop {
        let (sound, output, effects) = match rx.recv_timeout(Duration::from_secs(3)) {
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
        stream.as_ref().unwrap().mixer().add(clip);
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
