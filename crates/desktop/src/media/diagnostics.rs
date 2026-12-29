//! Observe callbacks from the worker. No logging, serialization or network
//! work on the output thread. Silence and a missing device are distinct.
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use livekit::{prelude::*, rtc_engine::EngineError, webrtc::stats::RtcStats};
use livekit_signaling::SignalError;
use ripcord_client::diagnostics::{Action, Reason, Stage};
use tokio::sync::watch;

pub(super) async fn connect(
    url: &str,
    token: &str,
    action: &Action,
    retries: u32,
) -> Result<(Room, tokio::sync::mpsc::UnboundedReceiver<RoomEvent>), RoomError> {
    // Surface the same initial attempts the SDK would otherwise hide. Never
    // retry a validated 401/403, even if the network is also unreliable.
    for attempt in 0..=retries {
        match Room::connect(url, token, super::room_options()).await {
            Ok(room) => {
                action.stage(Stage::MediaConnect, Reason::Ok);
                return Ok(room);
            }
            Err(error) => {
                let reason = connection_error(&error);
                action.stage(Stage::MediaConnect, reason);
                if attempt == retries || matches!(reason, Reason::Forbidden | Reason::Unauthorized)
                {
                    return Err(error);
                }
                action.retry();
            }
        }
    }
    unreachable!()
}

// Mark only failures from connecting the replacement. Publishing a track
// or opening a device can fail after the room is already connected.
#[derive(Debug)]
pub(crate) struct RetryableConnect;

impl std::fmt::Display for RetryableConnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connecting to the voice server")
    }
}

pub(super) fn replacement_error(error: RoomError) -> anyhow::Error {
    let transient = match &error {
        RoomError::Engine(EngineError::Connection(_)) => true,
        RoomError::Engine(EngineError::Signal(signal)) => match signal {
            SignalError::Client(status, _) => matches!(status.as_u16(), 408 | 429),
            SignalError::Server(..)
            | SignalError::Handshake { .. }
            | SignalError::Timeout(_)
            | SignalError::Connection(_)
            | SignalError::Closed
            | SignalError::SendError => true,
            _ => false,
        },
        _ => false,
    };
    if transient {
        anyhow::Error::new(error).context(RetryableConnect)
    } else {
        error.into()
    }
}

fn connection_error(error: &RoomError) -> Reason {
    match error {
        RoomError::Engine(EngineError::Signal(SignalError::Timeout(_))) => Reason::Timeout,
        RoomError::Engine(EngineError::Connection(message)) if message.ends_with("timed out") => {
            Reason::Timeout
        }
        RoomError::Engine(EngineError::Signal(SignalError::Client(status, _)))
            if matches!(status.as_u16(), 401 | 403) =>
        {
            Reason::http(status.as_u16())
        }
        _ => Reason::ConnectionFailed,
    }
}

// NetEq can synthesize PCM without receiving any packets. A callback by
// itself, or packets and PCM from different tracks, are not delivery.
#[derive(Default)]
struct Baseline {
    packets: Option<u64>,
    decoded: u64,
}

impl Baseline {
    fn observe(&mut self, packets: u64, decoded: u64, played: u64) -> (bool, bool) {
        if self.packets.is_none_or(|old| packets < old) || decoded < self.decoded {
            self.packets = Some(packets);
            self.decoded = decoded;
        }
        let received = packets > self.packets.unwrap() && decoded > self.decoded;
        (received, received && played > self.decoded)
    }
}

pub(super) struct Probe {
    pub action: Action,
    start: Instant,
    expected: bool,
    subscribed: bool,
    received: bool,
    reported_silence: bool,
    late: bool,
    done: bool,
    video: Option<watch::Receiver<()>>,
    tracks: HashMap<TrackSid, Baseline>,
}

impl Probe {
    pub fn new(action: Action, video: Option<watch::Receiver<()>>) -> Self {
        Self {
            action,
            video,
            tracks: HashMap::new(),
            start: Instant::now(),
            expected: false,
            subscribed: false,
            received: false,
            reported_silence: false,
            late: false,
            done: false,
        }
    }

    pub fn subscribed(&mut self) {
        if !self.subscribed && !self.done {
            self.action.stage(Stage::Subscribe, Reason::Ok);
            self.subscribed = true;
            self.start = Instant::now();
        }
    }

    pub fn failed(&mut self) {
        if self.done {
            self.action
                .fresh("voice.subscribe")
                .stage(Stage::Subscribe, Reason::SubscribeFailed);
        } else {
            self.action.stage(Stage::Subscribe, Reason::SubscribeFailed);
            self.late = true;
        }
    }

    pub fn expect_audio(&mut self, expected: bool) {
        if self.expected != expected {
            self.pause();
            self.expected = expected;
        }
    }

    pub async fn audio(&mut self, room: &Room, audio: &super::Audio, stream: Option<&TrackSid>) {
        if !self.waiting() {
            return;
        }
        if room.connection_state() != ConnectionState::Connected {
            self.pause();
            return;
        }
        let mut tracks = Vec::new();
        let mut enabled = false;
        let mut silenced = false;
        for participant in room.remote_participants().values() {
            for publication in participant.track_publications().values() {
                let wanted = match stream {
                    Some(sid) => *sid == publication.sid(),
                    None => publication.source() == TrackSource::Microphone,
                };
                if !wanted || publication.is_muted() {
                    continue;
                }
                let channel = super::audio::Channel::remote(
                    participant.identity().to_string(),
                    publication.source(),
                );
                if audio.silenced(&channel) {
                    silenced = true;
                    continue;
                }
                enabled = true;
                if let Some(RemoteTrack::Audio(track)) = publication.track() {
                    tracks.push(track);
                }
            }
        }
        // An unmuted publication with no track is a pending subscription.
        // An intentionally silent mix instead suspends the playout deadline.
        if !enabled {
            if silenced && !self.reported_silence {
                self.action.stage(Stage::Playback, Reason::Muted);
                self.reported_silence = true;
            }
            self.pause();
            return;
        }
        if tracks.is_empty() {
            self.tracks.clear();
            self.subscribed = false;
            self.check((false, false));
            return;
        }
        self.subscribed();
        self.tracks
            .retain(|sid, _| tracks.iter().any(|t| t.sid() == *sid));
        let mut progress = (false, false);
        let readings = futures_util::future::join_all(tracks.iter().map(|track| async {
            let stats = track.get_stats().await.ok()?;
            let packets = stats.into_iter().find_map(|s| match s {
                RtcStats::InboundRtp(s) if s.stream.kind == "audio" => {
                    Some(s.received.packets_received)
                }
                _ => None,
            })?;
            Some((track.sid(), packets))
        }));
        if let Ok(values) = tokio::time::timeout(Duration::from_millis(50), readings).await {
            for (sid, packets) in values.into_iter().flatten() {
                let (decoded, played) = audio.progress(&sid);
                let (received, playing) = self
                    .tracks
                    .entry(sid)
                    .or_default()
                    .observe(packets, decoded, played);
                progress.0 |= received;
                progress.1 |= playing;
            }
        }
        self.check(progress);
    }

    fn pause(&mut self) {
        self.tracks.clear();
        self.start = Instant::now();
    }

    pub fn waiting(&self) -> bool {
        !self.done && (self.expected || self.video.is_some())
    }

    pub fn check(&mut self, audio: (bool, bool)) {
        if !self.waiting() {
            return;
        }
        let (received, played, first, missing) = match &self.video {
            Some(frames) => {
                let new = frames.has_changed().unwrap_or(false);
                (new, false, Stage::FirstVideo, Reason::NoVideo)
            }
            None => (audio.0, audio.1, Stage::FirstAudio, Reason::NoAudio),
        };
        if received && !self.received {
            self.action.stage(first, Reason::Ok);
            self.received = true;
            self.start = Instant::now();
            if self.video.is_some() {
                // A decoded frame may never be presented by the window.
                self.done = true;
                return;
            }
        }
        if played && self.received {
            self.action.stage(Stage::Playback, Reason::Ok);
            self.done = true;
        } else if !self.late && self.start.elapsed() >= Duration::from_secs(10) {
            if !self.subscribed {
                self.action.stage(Stage::Subscribe, Reason::Timeout);
            } else if !self.received {
                self.action.stage(first, missing);
            } else {
                self.action.stage(Stage::Playback, Reason::Timeout);
            }
            self.late = true;
        }
    }
}

pub(super) fn result<T, E>(
    action: &Action,
    stage: Stage,
    failure: Reason,
    result: Result<T, E>,
) -> Result<T, E> {
    action.stage(stage, if result.is_ok() { Reason::Ok } else { failure });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_pcm_and_old_buffers_are_not_playback() {
        let mut b = Baseline::default();
        assert_eq!(b.observe(50, 960, 480), (false, false));
        assert_eq!(b.observe(50, 1440, 960), (false, false));
        assert_eq!(b.observe(51, 1440, 960), (true, false));
        assert_eq!(b.observe(52, 1920, 1440), (true, true));
        assert_eq!(b.observe(0, 1920, 1440), (false, false));
        assert_eq!(b.observe(1, 1920, 1920), (false, false));
    }

    #[test]
    fn muting_pauses_the_deadline_and_fresh_media_can_recover() {
        let mut probe = Probe::new(Action::local("voice.join"), None);
        probe.expect_audio(true);
        probe.subscribed();
        probe.start -= Duration::from_secs(12);
        probe.expect_audio(false);
        probe.check((false, false));
        assert!(!probe.late);
        probe.expect_audio(true);
        probe.start -= Duration::from_secs(12);
        probe.check((false, false));
        assert!(probe.late && !probe.done);
        probe.check((true, true));
        assert!(probe.done);
    }

    #[test]
    fn an_unready_media_proxy_can_recover_but_a_rejected_grant_is_final() {
        use reqwest::StatusCode;

        let retry = |signal| {
            replacement_error(RoomError::Engine(EngineError::Signal(signal)))
                .is::<RetryableConnect>()
        };
        assert!(retry(SignalError::Server(
            StatusCode::BAD_GATEWAY,
            String::new()
        )));
        // An intermediary can reject the upgrade. Only /rtc/validate
        // authoritatively rejects the token.
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            assert!(retry(SignalError::Handshake { status }));
            assert!(!retry(SignalError::Client(status, String::new())));
        }
    }

    #[test]
    fn ice_and_signalling_timeouts_have_a_specific_cause() {
        for error in [
            EngineError::Connection("wait_pc_connection timed out".into()),
            EngineError::Signal(SignalError::Timeout("rc-canary".into())),
        ] {
            assert_eq!(connection_error(&RoomError::Engine(error)), Reason::Timeout);
        }
    }
}
