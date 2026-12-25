//! Opaque action handles, rather than a Swift API accepting trace IDs,
//! attribute dictionaries or localized error descriptions.
use std::sync::Arc;

use ripcord_client::{
    diagnostics::{Action, Reason, Stage},
    protocol::Method,
};

use super::{Client, RipcordError};

#[derive(uniffi::Enum)]
pub enum VoiceOperation {
    Join,
    Restore,
    WatchScreen,
    Mute,
    Deafen,
    Microphone,
    Reconnect,
    Camera,
    WatchCamera,
    Screen,
}

#[derive(uniffi::Enum)]
pub enum VoiceStep {
    Connected,
    ConnectFailed,
    TimedOut,
    Disconnected,
    Removed,
    Replaced,
    DisconnectTimeout,
    Cancelled,
    Captured,
    CaptureFailed,
    Published,
    PublishFailed,
    Subscribed,
    SubscribeFailed,
    FirstAudio,
    FirstVideo,
    Playing,
    OutputUnavailable,
    Applied,
    Muted,
    ApplyFailed,
    NoAudio,
    NoVideo,
    Allowed,
    Denied,
    Interrupted,
    CaptureCancelled,
    CaptureTimeout,
}

#[derive(uniffi::Object)]
pub struct VoiceTrace(Action);

#[uniffi::export]
impl VoiceTrace {
    pub fn record(&self, step: VoiceStep) {
        use VoiceStep::*;
        let (stage, reason) = match step {
            Connected => (Stage::MediaConnect, Reason::Ok),
            ConnectFailed => (Stage::MediaConnect, Reason::ConnectionFailed),
            TimedOut => (Stage::MediaConnect, Reason::Timeout),
            Disconnected => (Stage::Disconnect, Reason::Closed),
            Removed => (Stage::Disconnect, Reason::Kicked),
            Replaced => (Stage::Disconnect, Reason::Conflict),
            DisconnectTimeout => (Stage::Disconnect, Reason::Timeout),
            Cancelled => (Stage::MediaConnect, Reason::Cancelled),
            Captured => (Stage::Capture, Reason::Ok),
            CaptureFailed => (Stage::Capture, Reason::InputUnavailable),
            Published => (Stage::Publish, Reason::Ok),
            PublishFailed => (Stage::Publish, Reason::PublishFailed),
            Subscribed => (Stage::Subscribe, Reason::Ok),
            SubscribeFailed => (Stage::Subscribe, Reason::SubscribeFailed),
            FirstAudio => (Stage::FirstAudio, Reason::Ok),
            FirstVideo => (Stage::FirstVideo, Reason::Ok),
            Playing => (Stage::Playback, Reason::Ok),
            OutputUnavailable => (Stage::Playback, Reason::OutputUnavailable),
            Applied => (Stage::Apply, Reason::Ok),
            Muted => (Stage::Apply, Reason::Muted),
            ApplyFailed => (Stage::Apply, Reason::InputUnavailable),
            NoAudio => (Stage::FirstAudio, Reason::NoAudio),
            NoVideo => (Stage::FirstVideo, Reason::NoVideo),
            Allowed => (Stage::Permission, Reason::Ok),
            Denied => (Stage::Permission, Reason::Forbidden),
            Interrupted => (Stage::Capture, Reason::Interrupted),
            CaptureCancelled => (Stage::Capture, Reason::Cancelled),
            CaptureTimeout => (Stage::Capture, Reason::Timeout),
        };
        self.0.stage(stage, reason);
    }

    pub fn retry(&self) {
        self.0.retry();
    }
}

#[uniffi::export]
impl Client {
    pub fn begin_voice(
        &self,
        operation: VoiceOperation,
        channel_id: Option<i64>,
    ) -> Option<Arc<VoiceTrace>> {
        use VoiceOperation::*;
        let name = match operation {
            Join => "voice.join",
            Restore => "voice.restoreOrJoin",
            WatchScreen => "voice.watchScreen",
            Mute => "voice.mute",
            Deafen => "voice.deafen",
            Microphone => "voice.microphone",
            Reconnect => "voice.reconnect",
            Camera => "voice.camera",
            WatchCamera => "voice.watchCamera",
            Screen => "voice.screen",
        };
        Some(Arc::new(VoiceTrace(
            self.open().ok()?.action(name, channel_id),
        )))
    }

    pub fn opened_chat(&self, channel_id: Option<i64>) {
        if let Ok(client) = self.open() {
            let op = if channel_id.is_some_and(|id| id > 0) {
                "channel.open"
            } else {
                "direct.open"
            };
            client
                .action(op, channel_id)
                .stage(Stage::Apply, Reason::Ok);
        }
    }
}

impl Client {
    pub(super) async fn voice_request<M: Method>(
        &self,
        params: M::Params,
        trace: Option<Arc<VoiceTrace>>,
    ) -> Result<M::Output, RipcordError> {
        match trace {
            Some(trace) => Ok(self.open()?.request_with::<M>(params, &trace.0).await?),
            None => self.request::<M>(params).await,
        }
    }
}
