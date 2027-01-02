//! On-demand WebRTC measurements for the current call.

use std::{collections::HashMap, sync::Arc, time::Duration};

use livekit::{prelude::*, webrtc::stats::RtcStats};
use tokio::sync::watch;

#[derive(Clone, Debug, Default)]
pub struct ConnectionStats {
    pub rtt_ms: Option<f64>,
    pub tracks: Vec<StreamStats>,
}

#[derive(Clone, Debug)]
pub struct StreamStats {
    pub source: TrackSource,
    /// None for a local sender, the publisher's identity for a receiver.
    pub identity: Option<String>,
    pub jitter_ms: Option<f64>,
    pub loss_percent: Option<f64>,
    /// Recent one-second rates, oldest first. Empty until two reports arrive.
    pub bitrate_bps: Vec<f64>,
    pub resolution: Option<(u32, u32)>,
    pub fps: Option<f64>,
    pub codec: Option<String>,
}

/// Changing rooms cancels even an in-flight SDK read and discards the old
/// counters. Neither this task nor its receiver holds a Session handle.
pub(super) async fn sample(
    mut rooms: watch::Receiver<Option<Arc<Room>>>,
    tx: watch::Sender<ConnectionStats>,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut previous = History::new();
    let mut room = rooms.borrow_and_update().clone();
    loop {
        tokio::select! {
            biased;
            _ = tx.closed() => break,
            changed = rooms.changed() => {
                if changed.is_err() {
                    break;
                }
                room = rooms.borrow_and_update().clone();
                previous.clear();
                tick.reset_immediately();
                tx.send_replace(ConnectionStats::default());
            }
            stats = async {
                tick.tick().await;
                read(room.as_ref().unwrap(), &mut previous).await
            }, if room.is_some() => {
                tx.send_replace(stats);
            }
        }
    }
}

#[derive(Default)]
struct Counters {
    timestamp: i64,
    bytes: u64,
    frames: u32,
    packets: u64,
    lost: i64,
    bitrate_bps: Vec<f64>,
}

type History = HashMap<(TrackSid, u32), Counters>;

async fn read(room: &Room, previous: &mut History) -> ConnectionStats {
    let Ok(Ok(report)) = tokio::time::timeout(Duration::from_secs(1), room.get_stats()).await
    else {
        previous.clear();
        return ConnectionStats::default();
    };
    let mut next = HashMap::new();
    // Dual peer connections have independent codec and transport IDs. Prefer
    // the selected publisher path, falling back to the subscriber for listeners.
    let outgoing = &report.publisher_stats;
    let incoming = &report.subscriber_stats;
    let rtt_ms = rtt(outgoing).or_else(|| rtt(incoming));
    let mut tracks = Vec::new();
    // A stopped share or camera stays published and old transceivers can
    // remain in the report. Start from the currently enabled LiveKit tracks.
    for publication in room.local_participant().track_publications().values() {
        let Some(track) = publication
            .track()
            .filter(|t| t.is_enabled() && !t.is_muted())
        else {
            continue;
        };
        let id = track.rtc_track().id();
        let Some(source_id) = outgoing.iter().find_map(|s| match s {
            RtcStats::MediaSource(s) if s.source.track_identifier == id => Some(&s.rtc.id),
            _ => None,
        }) else {
            continue;
        };
        for s in outgoing {
            let RtcStats::OutboundRtp(s) = s else {
                continue;
            };
            if s.outbound.media_source_id != *source_id || s.sent.packets_sent == 0 {
                continue;
            }
            let key = (publication.sid(), s.stream.ssrc);
            let mut counters = Counters {
                timestamp: s.rtc.timestamp,
                bytes: s.sent.bytes_sent,
                frames: s.outbound.frames_sent,
                ..Default::default()
            };
            // Outgoing jitter and loss are measured by the SFU. They aren't
            // available until the first RTCP receiver report for this sender.
            let feedback = outgoing.iter().find_map(|r| match r {
                RtcStats::RemoteInboundRtp(r) if r.remote_inbound.local_id == s.rtc.id => Some(r),
                _ => None,
            });
            let resolution = resolution(s.outbound.frame_width, s.outbound.frame_height);
            let fps = counters.rates(previous.remove(&key));
            tracks.push(StreamStats {
                source: publication.source(),
                identity: None,
                jitter_ms: feedback.map(|r| r.received.jitter * 1000.0),
                loss_percent: feedback.map(|r| r.remote_inbound.fraction_lost * 100.0),
                bitrate_bps: counters.bitrate_bps.clone(),
                resolution,
                fps: fps.filter(|_| resolution.is_some()),
                codec: codec(outgoing, &s.stream.codec_id),
            });
            next.insert(key, counters);
        }
    }
    for participant in room.remote_participants().values() {
        for publication in participant.track_publications().values() {
            let Some(track) = publication
                .track()
                .filter(|t| t.is_enabled() && !publication.is_muted())
            else {
                continue;
            };
            let id = track.rtc_track().id();
            for s in incoming {
                let RtcStats::InboundRtp(s) = s else { continue };
                if s.inbound.track_identifier != id || s.received.packets_received == 0 {
                    continue;
                }
                let key = (publication.sid(), s.stream.ssrc);
                let mut counters = Counters {
                    timestamp: s.rtc.timestamp,
                    bytes: s.inbound.bytes_received,
                    frames: s.inbound.frames_decoded,
                    packets: s.received.packets_received,
                    lost: s.received.packets_lost,
                    ..Default::default()
                };
                let resolution = resolution(s.inbound.frame_width, s.inbound.frame_height);
                let before = previous.remove(&key);
                let loss_percent = before.as_ref().and_then(|b| counters.loss(b));
                let fps = counters.rates(before);
                tracks.push(StreamStats {
                    source: publication.source(),
                    identity: Some(participant.identity().to_string()),
                    jitter_ms: Some(s.received.jitter * 1000.0),
                    loss_percent,
                    bitrate_bps: counters.bitrate_bps.clone(),
                    resolution,
                    fps: fps.filter(|_| resolution.is_some()),
                    codec: codec(incoming, &s.stream.codec_id),
                });
                next.insert(key, counters);
            }
        }
    }
    *previous = next;
    tracks.sort_by(|a, b| (&a.identity, a.source as u8).cmp(&(&b.identity, b.source as u8)));
    ConnectionStats { rtt_ms, tracks }
}

impl Counters {
    fn rates(&mut self, previous: Option<Self>) -> Option<f64> {
        let before = previous.filter(|b| b.timestamp > 0 && self.timestamp > b.timestamp)?;
        // Native libwebrtc reports microseconds, not browser milliseconds.
        let seconds = (self.timestamp - before.timestamp) as f64 / 1_000_000.0;
        if let Some(bytes) = self.bytes.checked_sub(before.bytes) {
            self.bitrate_bps = before.bitrate_bps;
            if self.bitrate_bps.len() == 32 {
                self.bitrate_bps.remove(0);
            }
            self.bitrate_bps.push(bytes as f64 * 8.0 / seconds);
        }
        self.frames
            .checked_sub(before.frames)
            .map(|n| n as f64 / seconds)
    }

    fn loss(&self, before: &Self) -> Option<f64> {
        let received = self.packets.checked_sub(before.packets)? as f64;
        // Late arrivals can reduce the cumulative number lost.
        let lost = (self.lost - before.lost).max(0) as f64;
        (received + lost > 0.0).then(|| 100.0 * lost / (received + lost))
    }
}

fn resolution(width: u32, height: u32) -> Option<(u32, u32)> {
    (width > 0 && height > 0).then_some((width, height))
}

fn codec(stats: &[RtcStats], id: &str) -> Option<String> {
    stats.iter().find_map(|s| match s {
        RtcStats::Codec(s) if s.rtc.id == id => s
            .codec
            .mime_type
            .split_once('/')
            .map(|(_, name)| name.to_owned()),
        _ => None,
    })
}

fn rtt(stats: &[RtcStats]) -> Option<f64> {
    // libwebrtc deserializes missing numeric fields as zero. A response
    // distinguishes a sub-millisecond loopback RTT from no measurement.
    let selected = stats.iter().find_map(|s| match s {
        RtcStats::Transport(s) => Some(&s.transport.selected_candidate_pair_id),
        _ => None,
    })?;
    stats.iter().find_map(|s| match s {
        RtcStats::CandidatePair(s)
            if s.rtc.id == *selected && s.candidate_pair.responses_received > 0 =>
        {
            Some(s.candidate_pair.current_round_trip_time * 1000.0)
        }
        _ => None,
    })
}
