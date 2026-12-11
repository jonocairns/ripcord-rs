use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::Value;

use crate::{Member, PresenceStatus, Ready, ServerInfo};

/// A server event. On the wire `e` holds the name and `d` the payload.
///
/// Later chunks add variants here (`message.created`, `channel.updated`, and
/// so on), each with an arm in [`Event::from_parts`]. Clients decode names
/// they do not know as [`Event::Unknown`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "e", content = "d")]
pub enum Event {
    /// The starting snapshot, always the first event on a connection.
    #[serde(rename = "ready")]
    Ready(Box<Ready>),
    /// A user registered.
    #[serde(rename = "user.created")]
    UserCreated(Member),
    /// A user's public profile or roles changed.
    #[serde(rename = "user.updated")]
    UserUpdated(Member),
    /// A user came online, went offline, or changed their status.
    #[serde(rename = "user.presence")]
    UserPresence(PresenceUpdate),
    /// Public server settings changed.
    #[serde(rename = "server.updated")]
    ServerUpdated(ServerInfo),
    /// An event this client version does not know. Servers never send it.
    #[serde(skip)]
    Unknown,
}

impl Event {
    /// Decodes an event from its wire name and payload.
    pub fn from_parts(name: &str, data: Value) -> Result<Event, serde_json::Error> {
        Ok(match name {
            "ready" => Event::Ready(serde_json::from_value(data)?),
            "user.created" => Event::UserCreated(serde_json::from_value(data)?),
            "user.updated" => Event::UserUpdated(serde_json::from_value(data)?),
            "user.presence" => Event::UserPresence(serde_json::from_value(data)?),
            "server.updated" => Event::ServerUpdated(serde_json::from_value(data)?),
            _ => Event::Unknown,
        })
    }
}

impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            e: String,
            #[serde(default)]
            d: Value,
        }
        let raw = Raw::deserialize(deserializer)?;
        Event::from_parts(&raw.e, raw.d).map_err(D::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceUpdate {
    pub user_id: i64,
    pub status: PresenceStatus,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Me, PROTOCOL_VERSION};

    #[test]
    fn every_variant_round_trips_through_from_parts() {
        let server = ServerInfo {
            id: "s".into(),
            name: "n".into(),
            description: None,
            version: "1".into(),
            has_password: false,
            allow_new_users: true,
        };
        let member = Member {
            id: 2,
            name: "m".into(),
            bio: None,
            banner_color: None,
            role_ids: vec![2],
            banned: false,
            status: PresenceStatus::Online,
            created_at: 1,
        };
        let events = [
            Event::Ready(Box::new(Ready {
                protocol_version: PROTOCOL_VERSION,
                server: server.clone(),
                me: Me {
                    id: 2,
                    identity: "m".into(),
                    must_change_password: false,
                    totp_enabled: false,
                },
                roles: vec![],
                members: vec![member.clone()],
                categories: vec![],
                channels: vec![],
            })),
            Event::UserCreated(member.clone()),
            Event::UserUpdated(member),
            Event::UserPresence(PresenceUpdate {
                user_id: 2,
                status: PresenceStatus::Away,
            }),
            Event::ServerUpdated(server),
        ];
        for event in events {
            let wire = serde_json::to_value(&event).unwrap();
            assert_eq!(serde_json::from_value::<Event>(wire).unwrap(), event);
        }
    }
}
