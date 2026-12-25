//! Voice channels.
//!
//! The server keeps one voice seat per user. `voice.join` takes a seat and
//! returns a LiveKit token; the client then connects the LiveKit SDK to the
//! server's own origin (the same host and port as `/ws`, with `ws://` or
//! `wss://`), where the server proxies LiveKit's signalling at `/rtc`. The
//! token's identity is `user-<id>` and its room is `voice-<channel id>`.
//!
//! The token only allows the sources in [`VoiceJoinOutput::sources`]:
//! `SPEAK` gives the microphone, `SHARE_SCREEN` gives the screen share and
//! its audio, and `WEBCAM` gives the camera. With none, the user listens
//! only. When an admin change alters them, the server updates the live
//! LiveKit grant, which stops a track whose source was revoked; clients
//! should unpublish revoked sources on LiveKit's permission-changed event.
//!
//! When the WebSocket drops, the seat stays for a grace period (60 s) while
//! LiveKit media keeps flowing. A client that reconnects in time calls
//! `voice.restoreOrJoin` to take it back. Kicks, bans, and losing access to
//! the channel end the seat and remove the user from the LiveKit room.

use serde::{Deserialize, Serialize};

use crate::{Empty, Method};

/// What others see of a user in voice. `webcam_enabled` and
/// `sharing_screen` mean the user has an unmuted camera or screen track
/// published in LiveKit, so a share kept published and muted between
/// shares reads as not sharing (within about a second of the mute);
/// `mic_muted` and `sound_muted` (deafen) are what the client reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceState {
    pub mic_muted: bool,
    pub sound_muted: bool,
    pub webcam_enabled: bool,
    pub sharing_screen: bool,
}

/// A user's seat in a voice channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceMember {
    pub channel_id: i64,
    pub user_id: i64,
    pub state: VoiceState,
}

/// A user left a voice channel, or was removed from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLeft {
    pub channel_id: i64,
    pub user_id: i64,
}

/// A LiveKit publish source, named as LiveKit names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSource {
    Microphone,
    Camera,
    ScreenShare,
    ScreenShareAudio,
    /// A source this client version does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceJoinParams {
    pub channel_id: i64,
    /// Forced on without `SPEAK`.
    #[serde(default)]
    pub mic_muted: bool,
    #[serde(default)]
    pub sound_muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceJoinOutput {
    pub channel_id: i64,
    /// A LiveKit access token for the channel's room. LiveKit refreshes it
    /// while connected.
    pub token: String,
    /// The LiveKit participant identity, `user-<id>`.
    pub identity: String,
    /// The LiveKit room, `voice-<channel id>`.
    pub room: String,
    /// What the token allows the user to publish; empty means listen-only.
    pub sources: Vec<VoiceSource>,
    /// Everyone in the channel, including the caller.
    pub members: Vec<VoiceMember>,
    /// `voice.restoreOrJoin` took back the caller's seat instead of taking a
    /// new one. Always false for `voice.join`.
    #[serde(default)]
    pub restored: bool,
}

/// Absent fields stay unchanged. Unmuting without `SPEAK` is ignored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceUpdateStateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_muted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_muted: Option<bool>,
}

/// Needs `JOIN_VOICE_CHANNELS` and the channel's `JOIN`. Takes a seat in the
/// channel, leaving any other voice channel first. A seat held by another
/// connection of the same user moves to this one, and LiveKit disconnects
/// the old connection's media as a duplicate identity. Clears the restore
/// block a kick sets.
#[derive(Debug, Clone, Copy)]
pub struct VoiceJoin;

impl Method for VoiceJoin {
    const NAME: &'static str = "voice.join";
    type Params = VoiceJoinParams;
    type Output = VoiceJoinOutput;
}

/// For reconnecting clients: takes back the caller's seat in the channel if
/// it is waiting out its grace period, otherwise joins as `voice.join` does.
/// Fails with `conflict` when the caller sits in another channel or another
/// open connection holds the seat, and with `forbidden` for 60 s after a
/// kick.
#[derive(Debug, Clone, Copy)]
pub struct VoiceRestoreOrJoin;

impl Method for VoiceRestoreOrJoin {
    const NAME: &'static str = "voice.restoreOrJoin";
    type Params = VoiceJoinParams;
    type Output = VoiceJoinOutput;
}

/// Leaves voice and removes the caller from the LiveKit room.
#[derive(Debug, Clone, Copy)]
pub struct VoiceLeave;

impl Method for VoiceLeave {
    const NAME: &'static str = "voice.leave";
    type Params = Empty;
    type Output = Empty;
}

/// Sets mute and deafen. Returns the resulting state.
#[derive(Debug, Clone, Copy)]
pub struct VoiceUpdateState;

impl Method for VoiceUpdateState {
    const NAME: &'static str = "voice.updateState";
    type Params = VoiceUpdateStateParams;
    type Output = VoiceState;
}

/// An explicit viewing choice. Reconnecting media does not change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceWatchParams {
    pub publisher_id: Option<i64>,
    pub source: VoiceSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceWatcher {
    pub channel_id: i64,
    pub joined: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct VoiceWatch;

impl Method for VoiceWatch {
    const NAME: &'static str = "voice.watch";
    type Params = VoiceWatchParams;
    type Output = Empty;
}

/// Changes one source without replacing the caller's other viewing choices.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceWatchTrackParams {
    pub publisher_id: i64,
    pub source: VoiceSource,
    pub watching: bool,
    /// A publisher mute or media recovery, rather than a viewer action.
    #[serde(default)]
    pub automatic: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct VoiceWatchTrack;

impl Method for VoiceWatchTrack {
    const NAME: &'static str = "voice.watchTrack";
    type Params = VoiceWatchTrackParams;
    type Output = Empty;
}
