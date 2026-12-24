//! The frames that travel over `/ws`, one JSON text message each.
//!
//! ```text
//! client → {"t":"auth","token":"<access token>"}            first frame, within 10 s
//! server → {"t":"ev","seq":1,"e":"ready","d":{...}}         or a close with a code from `close`
//! client → {"t":"req","id":7,"m":"auth.totp.status","p":{}}
//! server → {"t":"res","id":7,"ok":{...}}  or  {"t":"res","id":7,"err":{"code":"forbidden","message":"..."}}
//! server → {"t":"ev","seq":2,"e":"user.created","d":{...}}
//! client → {"t":"ping"}   server → {"t":"pong"}
//! ```
//!
//! `seq` counts the events on one connection, starting at 1 with `ready`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ErrorBody, Event};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum ClientFrame {
    Auth {
        token: String,
        /// Identifies one client instance across its reconnects, so a
        /// reconnect can take back the voice seat its earlier socket still
        /// holds (`voice.restoreOrJoin`). Optional; older clients omit it.
        #[serde(
            rename = "clientInstanceId",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        client_instance_id: Option<String>,
    },
    Req {
        id: u64,
        m: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        traceparent: Option<String>,
        #[serde(default)]
        p: Value,
    },
    Ping,
}

// Frames live only between the socket and the event queue, so a large
// `Ev` costs nothing worth boxing every message event for.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum ServerFrame {
    Res(Response),
    Ev(EventFrame),
    Pong,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Ok(Value),
    Err(ErrorBody),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventFrame {
    pub seq: u64,
    #[serde(flatten)]
    pub event: Event,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{ErrorCode, PresenceStatus, PresenceUpdate};

    fn round_trip(frame: &ServerFrame, wire: Value) {
        assert_eq!(serde_json::to_value(frame).unwrap(), wire);
        assert_eq!(&serde_json::from_value::<ServerFrame>(wire).unwrap(), frame);
    }

    #[test]
    fn server_frames_match_the_documented_wire_shape() {
        round_trip(
            &ServerFrame::Res(Response {
                id: 7,
                outcome: Outcome::Ok(json!({"enabled": true})),
            }),
            json!({"t": "res", "id": 7, "ok": {"enabled": true}}),
        );
        round_trip(
            &ServerFrame::Res(Response {
                id: 8,
                outcome: Outcome::Err(ErrorBody::new(ErrorCode::Forbidden, "no")),
            }),
            json!({"t": "res", "id": 8, "err": {"code": "forbidden", "message": "no"}}),
        );
        round_trip(
            &ServerFrame::Ev(EventFrame {
                seq: 42,
                event: Event::UserPresence(PresenceUpdate {
                    user_id: 3,
                    status: PresenceStatus::Offline,
                }),
            }),
            json!({"t": "ev", "seq": 42, "e": "user.presence", "d": {"userId": 3, "status": "offline"}}),
        );
        round_trip(&ServerFrame::Pong, json!({"t": "pong"}));
    }

    #[test]
    fn client_request_without_params_defaults_to_null() {
        let frame: ClientFrame =
            serde_json::from_value(json!({"t": "req", "id": 1, "m": "auth.totp.status"})).unwrap();
        assert_eq!(
            frame,
            ClientFrame::Req {
                id: 1,
                m: "auth.totp.status".into(),
                traceparent: None,
                p: Value::Null
            }
        );
    }

    #[test]
    fn older_clients_decode_events_and_codes_they_do_not_know() {
        let frame: ServerFrame = serde_json::from_value(
            json!({"t": "ev", "seq": 5, "e": "thread.created", "d": {"id": 1}}),
        )
        .unwrap();
        assert_eq!(
            frame,
            ServerFrame::Ev(EventFrame {
                seq: 5,
                event: Event::Unknown
            })
        );

        let err: ErrorBody =
            serde_json::from_value(json!({"code": "quota_exceeded", "message": "full"})).unwrap();
        assert_eq!(err.code, ErrorCode::Unknown);
    }
}
