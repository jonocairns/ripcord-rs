//! The only projection of SDK spans that may leave a process. No resource
//! detectors, ambient context, baggage, exception events or catch-all fields.
use std::{
    io::Write,
    sync::{LazyLock, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use opentelemetry::{
    Context, KeyValue,
    trace::{
        Span as _, SpanContext, SpanId, Status, TraceContextExt, TraceFlags, TraceId, TraceState,
        Tracer, TracerProvider,
    },
};
use opentelemetry_sdk::{
    Resource,
    trace::{Sampler, SdkTracer, SdkTracerProvider, Span},
};
use serde::{Deserialize, Serialize};

use crate::{ErrorCode, Method, methods::*, voice::*};

pub const BATCH_SIZE: usize = 12;
pub const MAX_BYTES: usize = 8192;
pub const MAX_AGE_MS: u64 = 60_000;
pub const FAILURE_AGE_MS: u64 = 600_000;

/// Return a compiled-in name, never a string supplied by the peer.
pub fn rpc_name(name: &str) -> &'static str {
    const RPC: &[&str] = &[
        ChangePassword::NAME,
        SignOutEverywhere::NAME,
        TotpStatus::NAME,
        TotpSetup::NAME,
        TotpConfirm::NAME,
        TotpDisable::NAME,
        TotpRegenerateRecoveryCodes::NAME,
        ClaimOwnership::NAME,
        UpdateServerSettings::NAME,
        CreateInvite::NAME,
        ListInvites::NAME,
        DeleteInvite::NAME,
        CreateRole::NAME,
        UpdateRole::NAME,
        DeleteRole::NAME,
        SetDefaultRole::NAME,
        AddUserRole::NAME,
        RemoveUserRole::NAME,
        CreateCategory::NAME,
        UpdateCategory::NAME,
        DeleteCategory::NAME,
        ReorderCategories::NAME,
        CreateChannel::NAME,
        UpdateChannel::NAME,
        DeleteChannel::NAME,
        ReorderChannels::NAME,
        GetChannelOverrides::NAME,
        SetChannelOverride::NAME,
        DeleteChannelOverride::NAME,
        UpdateProfile::NAME,
        SetStatus::NAME,
        UnbanUser::NAME,
        DeleteUser::NAME,
        ResetUserPassword::NAME,
        ResetUserTotp::NAME,
        KickUser::NAME,
        BanUser::NAME,
        SendDirect::NAME,
        CreateGroup::NAME,
        RenameGroup::NAME,
        LeaveGroup::NAME,
        MarkDirectRead::NAME,
        SetDirectBlock::NAME,
        SendMessage::NAME,
        EditMessage::NAME,
        DeleteMessage::NAME,
        RemovePreview::NAME,
        ListMessages::NAME,
        ToggleReaction::NAME,
        RemoveReaction::NAME,
        SignalTyping::NAME,
        MarkChannelRead::NAME,
        RotateFileAccessToken::NAME,
        DeleteTempFile::NAME,
        DeleteAttachment::NAME,
        RefreshFileAccessTokens::NAME,
        CreateEmoji::NAME,
        RenameEmoji::NAME,
        DeleteEmoji::NAME,
        SetAvatar::NAME,
        SetBanner::NAME,
        SetServerLogo::NAME,
        GetStorageSettings::NAME,
        UpdateStorageSettings::NAME,
        GetVoiceAlerts::NAME,
        SetVoiceAlerts::NAME,
        VoiceJoin::NAME,
        VoiceRestoreOrJoin::NAME,
        VoiceLeave::NAME,
        VoiceUpdateState::NAME,
        VoiceWatch::NAME,
        VoiceWatchTrack::NAME,
    ];
    RPC.iter()
        .copied()
        .find(|n| *n == name)
        .unwrap_or("unknown")
}

pub fn channel(method: &str, params: &serde_json::Value) -> Option<i64> {
    // Directs use negative channel ids. Never inspect messageId, userId or
    // extraneous channelId fields on methods that do not accept one.
    match method {
        VoiceJoin::NAME
        | VoiceRestoreOrJoin::NAME
        | SendMessage::NAME
        | ListMessages::NAME
        | MarkChannelRead::NAME
        | UpdateChannel::NAME
        | DeleteChannel::NAME
        | GetChannelOverrides::NAME
        | SetChannelOverride::NAME
        | DeleteChannelOverride::NAME
        | RotateFileAccessToken::NAME => params.get("channelId")?.as_i64().filter(|id| *id > 0),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Request,
    Handle,
    Authenticate,
    Connect,
    InitialState,
    Refresh,
    Acknowledge,
    Permission,
    Transfer,
    Headers,
    Capture,
    MediaConnect,
    Publish,
    Subscribe,
    FirstAudio,
    FirstVideo,
    Playback,
    Apply,
    MixMaster,
    MixVoice,
    MixStream,
    Disconnect,
    Deliver,
    Start,
    Ready,
    Cleanup,
    Query,
    Acquire,
    Output,
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Ok,
    Muted,
    BadRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    RateLimited,
    UnknownMethod,
    Internal,
    Protocol,
    Network,
    Timeout,
    Interrupted,
    Closed,
    Kicked,
    Banned,
    TooSlow,
    Shutdown,
    QuotaExceeded,
    TooLarge,
    CaptureFailed,
    InputUnavailable,
    OutputUnavailable,
    PublishFailed,
    SubscribeFailed,
    ConnectionFailed,
    DeviceFallback,
    NoAudio,
    NoVideo,
    Cancelled,
    Malformed,
    Expired,
    QueueFull,
    Slow,
    InstallFailed,
    SpawnFailed,
    Exited,
    RestartRequested,
    Storage,
}

impl From<ErrorCode> for Reason {
    fn from(code: ErrorCode) -> Self {
        match code {
            ErrorCode::BadRequest => Self::BadRequest,
            ErrorCode::Unauthorized => Self::Unauthorized,
            ErrorCode::Forbidden => Self::Forbidden,
            ErrorCode::NotFound => Self::NotFound,
            ErrorCode::Conflict => Self::Conflict,
            ErrorCode::RateLimited => Self::RateLimited,
            ErrorCode::UnknownMethod => Self::UnknownMethod,
            ErrorCode::Internal => Self::Internal,
            ErrorCode::Unknown => Self::Protocol,
        }
    }
}

impl Reason {
    pub fn success(self) -> bool {
        matches!(self, Self::Ok | Self::Muted)
    }

    pub fn http(code: u16) -> Self {
        match code {
            100..=399 => Self::Ok,
            401 => Self::Unauthorized,
            403 => Self::Forbidden,
            404 => Self::NotFound,
            408 | 504 => Self::Timeout,
            409 => Self::Conflict,
            413 => Self::TooLarge,
            429 => Self::RateLimited,
            500.. => Self::Internal,
            _ => Self::BadRequest,
        }
    }

    pub fn close(code: u16) -> Self {
        match code {
            crate::close::KICKED => Self::Kicked,
            crate::close::BANNED => Self::Banned,
            crate::close::UNAUTHORIZED => Self::Unauthorized,
            crate::close::TOO_SLOW => Self::TooSlow,
            crate::close::SERVER_SHUTDOWN => Self::Shutdown,
            _ => Self::Closed,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub t: BatchTag,
    pub events: Vec<Record>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum BatchTag {
    #[serde(rename = "diagnostics")]
    Diagnostics,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    // Only elapsed time crosses the wire. Never trust a device clock.
    pub age_ms: u64,
    trace_id: String,
    span_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_span_id: Option<String>,
    operation: String,
    platform: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<i64>,
    stage: Stage,
    pub reason: Reason,
    duration_ms: u32,
    elapsed_ms: u32,
    retries: u16,
    pub count: u16,
}

fn valid_id(s: &str, width: usize) -> bool {
    s.len() == width
        && s.bytes().any(|b| b != b'0')
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn client_operation(op: &str) -> bool {
    rpc_name(op) != "unknown"
        || matches!(
            op,
            "connect"
                | "reconnect"
                | "/refresh"
                | "/logout"
                | "/upload"
                | "/public/{name}"
                | "channel.open"
                | "direct.open"
                | "voice.reconnect"
                | "voice.mute"
                | "voice.deafen"
                | "voice.input"
                | "voice.output"
                | "voice.mix"
                | "voice.streamAudio"
                | "voice.subscribe"
                | "voice.microphone"
                | "voice.camera"
                | "voice.screen"
                | "voice.watchCamera"
                | "voice.watchScreen"
                | "diagnostics.drop"
        )
}

impl Record {
    pub fn expired(&self) -> bool {
        self.age_ms
            > if self.reason.success() {
                MAX_AGE_MS
            } else {
                FAILURE_AGE_MS
            }
    }

    pub fn validate_client(&self) -> Result<(), Reason> {
        if self.expired() {
            return Err(Reason::Expired);
        }
        if !valid_id(&self.trace_id, 32)
            || !valid_id(&self.span_id, 16)
            || self
                .parent_span_id
                .as_ref()
                .is_some_and(|id| !valid_id(id, 16) || id == &self.span_id)
            || !matches!(
                self.platform.as_str(),
                "linux" | "windows" | "macos" | "ios"
            )
            || self.channel_id.is_some_and(|id| id <= 0)
            || self.duration_ms > self.elapsed_ms
            || self.count == 0
            || (self.count > 1 && self.operation != "diagnostics.drop")
            || !client_operation(&self.operation)
        {
            return Err(Reason::Malformed);
        }
        Ok(())
    }

    /// Local client records and validated remote records share the same
    /// serializer. Identity, component, severity and source are not wire fields.
    pub fn write(&self, server: bool, username: Option<&str>, code: Option<u16>) {
        let (level, outcome) = match self.reason {
            Reason::Ok
                if self.retries > 0
                    && matches!(
                        self.stage,
                        Stage::Acknowledge
                            | Stage::MediaConnect
                            | Stage::InitialState
                            | Stage::Transfer
                            | Stage::Playback
                            | Stage::Apply
                            | Stage::Ready
                            | Stage::Output
                            | Stage::Input
                    ) =>
            {
                ("INFO", "recovered")
            }
            Reason::Muted if self.stage == Stage::Playback => ("INFO", "suppressed"),
            Reason::Ok | Reason::Muted => ("INFO", "success"),
            Reason::DeviceFallback | Reason::Slow | Reason::RestartRequested => {
                ("WARN", "degraded")
            }
            Reason::Internal | Reason::Storage | Reason::SpawnFailed | Reason::Exited => {
                ("ERROR", "failed")
            }
            _ => ("WARN", "failed"),
        };
        let mut fields = serde_json::to_value(self).expect("diagnostic serializes");
        fields.as_object_mut().unwrap().remove("age_ms");
        let received = now_ms();
        fields["event_ms"] = received.saturating_sub(self.age_ms).into();
        if self.operation == "diagnostics.drop" {
            fields["count_unit"] = if server { "batches" } else { "events" }.into();
        }
        fields["source"] = if server { "server" } else { "client" }.into();
        fields["outcome"] = outcome.into();
        fields["received_ms"] = received.into();
        match username {
            Some("") => fields["username_omitted"] = true.into(),
            Some(name) => fields["username"] = name.into(),
            None => {}
        }
        if let Some(code) = code {
            fields["code"] = code.into();
        }
        let line = serde_json::json!({"level": level, "fields": fields});
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

static TRACER: LazyLock<SdkTracer> = LazyLock::new(|| {
    SdkTracerProvider::builder()
        .with_resource(Resource::builder_empty().build())
        .with_sampler(Sampler::AlwaysOn)
        .build()
        .tracer("ripcord")
});

fn remote(value: &str) -> Option<Context> {
    let mut parts = value.split('-');
    let (version, trace, span, flags) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if version != "00"
        || flags != "01"
        || parts.next().is_some()
        || !valid_id(trace, 32)
        || !valid_id(span, 16)
    {
        return None;
    }
    Some(Context::new().with_remote_span_context(SpanContext::new(
        TraceId::from_hex(trace).ok()?,
        SpanId::from_hex(span).ok()?,
        TraceFlags::SAMPLED,
        true,
        TraceState::default(),
    )))
}

/// A single action, never a connection-wide or account-wide trace. The first
/// stage owns the root; later stages and cross-process handlers are children.
pub struct Trace {
    operation: &'static str,
    channel: Option<i64>,
    root: SpanContext,
    start: Instant,
    current: Mutex<(Instant, Option<Span>)>,
}

impl Trace {
    pub fn started(operation: &'static str, start: Instant) -> Self {
        let span = TRACER
            .span_builder(operation)
            .with_start_time(SystemTime::now() - start.elapsed())
            .start_with_context(&*TRACER, &Context::new());
        Self {
            operation,
            channel: None,
            root: span.span_context().clone(),
            start,
            current: Mutex::new((start, Some(span))),
        }
    }

    pub fn new(operation: &'static str, channel: Option<i64>, parent: Option<&str>) -> Self {
        let span =
            TRACER.start_with_context(operation, &parent.and_then(remote).unwrap_or_default());
        let start = Instant::now();
        Self {
            operation,
            channel: channel.filter(|id| *id > 0),
            root: span.span_context().clone(),
            start,
            current: Mutex::new((start, Some(span))),
        }
    }

    pub fn traceparent(&self) -> String {
        format!("00-{}-{}-01", self.root.trace_id(), self.root.span_id())
    }

    pub fn channel(&self) -> Option<i64> {
        self.channel
    }

    pub fn record(&self, stage: Stage, reason: Reason, retries: u16) -> Record {
        let mut current = self.current.lock().unwrap();
        let now = Instant::now();
        let duration = now - current.0;
        current.0 = now;
        let mut span = current.1.take().unwrap_or_else(|| {
            let parent = Context::new().with_remote_span_context(self.root.clone());
            TRACER
                .span_builder(self.operation)
                .with_start_time(SystemTime::now() - duration)
                .start_with_context(&*TRACER, &parent)
        });
        span.set_attribute(KeyValue::new("stage", format!("{stage:?}")));
        span.set_attribute(KeyValue::new("retries", i64::from(retries)));
        span.set_status(if reason.success() {
            Status::Ok
        } else {
            Status::error(format!("{reason:?}"))
        });
        // Project only the SDK context and compiled-in name. Never serialize
        // arbitrary attributes, events, errors or a process-wide provider.
        let data = span.exported_data().expect("always-on Ripcord tracer");
        span.end();
        let millis = |d: std::time::Duration| d.as_millis().min(u32::MAX as u128) as u32;
        Record {
            age_ms: 0,
            trace_id: data.span_context.trace_id().to_string(),
            span_id: data.span_context.span_id().to_string(),
            parent_span_id: (data.parent_span_id != SpanId::INVALID)
                .then(|| data.parent_span_id.to_string()),
            operation: data.name.into_owned(),
            platform: std::env::consts::OS.into(),
            channel_id: self.channel,
            stage,
            reason,
            duration_ms: millis(duration),
            elapsed_ms: millis(now - self.start),
            retries,
            count: 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_action_is_a_fresh_sdk_root_and_only_valid_w3c_context_crosses_the_wire() {
        let action = Trace::new(SendMessage::NAME, Some(-17), None);
        let parent = action.traceparent();
        let request = action.record(Stage::Request, Reason::Ok, 0);
        let server = Trace::new(SendMessage::NAME, Some(-17), Some(&parent)).record(
            Stage::Handle,
            Reason::Ok,
            0,
        );
        assert_eq!(server.trace_id, request.trace_id);
        assert_eq!(server.parent_span_id.as_ref(), Some(&request.span_id));
        assert_ne!(server.span_id, request.span_id);
        assert_eq!(server.channel_id, None);
        for value in [
            None,
            Some("rc-canary"),
            Some(&format!("{parent}-extra")[..]),
        ] {
            let next =
                Trace::new(SendMessage::NAME, None, value).record(Stage::Request, Reason::Ok, 0);
            assert!(next.parent_span_id.is_none());
            assert_ne!(next.trace_id, request.trace_id);
        }
    }

    #[test]
    fn only_typed_bounded_client_records_are_accepted() {
        let r = Trace::new(VoiceJoin::NAME, Some(2), None).record(Stage::Playback, Reason::Ok, 0);
        assert_eq!(r.validate_client(), Ok(()));
        assert_eq!(
            Record {
                age_ms: MAX_AGE_MS + 1,
                ..r.clone()
            }
            .validate_client(),
            Err(Reason::Expired)
        );
        for (field, value) in [
            ("username", json!("iris")),
            ("event_ms", json!(now_ms() + 300_000)),
            ("source", json!("server")),
            ("user_id", json!(1)),
            ("trace_id", json!("00000000000000000000000000000000")),
            ("parent_span_id", json!("rc-canary-secret")),
            ("platform", json!("hostname")),
            ("channel_id", json!(-1)),
            ("operation", json!("database")),
            ("stage", json!("rc-canary")),
            ("reason", json!("rc-canary")),
            ("count", json!(65536)),
        ] {
            let mut candidate = json!(&r);
            candidate[field] = value;
            assert!(
                !serde_json::from_value::<Record>(candidate)
                    .is_ok_and(|record| record.validate_client().is_ok()),
                "{field}"
            );
        }
    }
}
