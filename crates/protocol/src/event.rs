use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::Value;

use crate::{
    Category, Channel, ChannelAccess, DirectSummary, Emoji, FileAccessChanged, Member, Message,
    MessageDeleted, PresenceStatus, ReadState, Ready, Role, ServerInfo, Typing, VoiceLeft,
    VoiceMember,
    methods::{ChannelIdParams, SetDirectBlockParams},
};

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
    /// A user was deleted.
    #[serde(rename = "user.deleted")]
    UserDeleted(Deleted),
    /// Public server settings changed.
    #[serde(rename = "server.updated")]
    ServerUpdated(ServerInfo),
    #[serde(rename = "role.created")]
    RoleCreated(Role),
    /// A role's name, colour, permissions, or default flag changed.
    #[serde(rename = "role.updated")]
    RoleUpdated(Role),
    /// A role was deleted. Its members fall back to the default role, which
    /// arrives as `user.updated`.
    #[serde(rename = "role.deleted")]
    RoleDeleted(Deleted),
    #[serde(rename = "category.created")]
    CategoryCreated(Category),
    /// A category was renamed or moved.
    #[serde(rename = "category.updated")]
    CategoryUpdated(Category),
    /// A category was deleted, after a `channel.deleted` for each of its
    /// channels the receiver could see.
    #[serde(rename = "category.deleted")]
    CategoryDeleted(Deleted),
    /// The receiver can now see this channel: it was created, made public, or
    /// a grant opened it. Treat it as an upsert.
    #[serde(rename = "channel.created")]
    ChannelCreated(Channel),
    /// A channel the receiver can see changed.
    #[serde(rename = "channel.updated")]
    ChannelUpdated(Channel),
    /// The receiver can no longer see this channel: it was deleted, made
    /// private, or a grant was revoked. Drop it and everything in it.
    #[serde(rename = "channel.deleted")]
    ChannelDeleted(Deleted),
    /// The receiver's permissions in private channels changed. It replaces
    /// `Ready::channel_permissions` and arrives before the `channel.created`
    /// or `channel.deleted` events of the same change.
    #[serde(rename = "channel.permissions")]
    ChannelPermissions(ChannelPermissionsUpdate),
    /// Upsert the caller's conversation. Send before the first message or
    /// read event for a new conversation, and on name or membership changes.
    /// A deletion that changes the latest timestamp needs a fresh summary;
    /// a changed unread count needs the affected reader's `channel.readState`.
    #[serde(rename = "direct.updated")]
    DirectUpdated(DirectSummary),
    /// An account deletion removed messages or reactions across loaded pages.
    #[serde(rename = "direct.historyChanged")]
    DirectHistoryChanged(ChannelIdParams),
    /// The caller lost access. Drop the conversation and its read state.
    #[serde(rename = "direct.removed")]
    DirectRemoved(Deleted),
    /// The receiver blocked or unblocked someone on one of their devices.
    #[serde(rename = "direct.blockChanged")]
    DirectBlockChanged(SetDirectBlockParams),
    /// The receiver's read state in a channel changed: they read it on some
    /// connection, or the channel just became visible to them.
    #[serde(rename = "channel.readState")]
    ChannelReadState(ReadState),
    /// A channel's attachment tokens were rotated.
    #[serde(rename = "channel.fileAccess")]
    ChannelFileAccess(FileAccessChanged),
    /// A message was sent in a channel the receiver can see.
    #[serde(rename = "message.created")]
    MessageCreated(Message),
    /// A message was edited, a reaction was toggled, or an attachment was
    /// removed. Replace the whole message.
    #[serde(rename = "message.updated")]
    MessageUpdated(Message),
    #[serde(rename = "message.deleted")]
    MessageDeleted(MessageDeleted),
    #[serde(rename = "message.typing")]
    MessageTyping(Typing),
    #[serde(rename = "emoji.created")]
    EmojiCreated(Emoji),
    /// A custom emoji was renamed.
    #[serde(rename = "emoji.updated")]
    EmojiUpdated(Emoji),
    #[serde(rename = "emoji.deleted")]
    EmojiDeleted(Deleted),
    /// A user took a seat in a voice channel the receiver can see. Also sent
    /// for each member when a voice channel becomes visible.
    #[serde(rename = "voice.joined")]
    VoiceJoined(VoiceMember),
    /// A user left a voice channel, or was removed from it. The removed user
    /// gets it too, even after losing sight of the channel.
    #[serde(rename = "voice.left")]
    VoiceLeft(VoiceLeft),
    /// A voice member's mute, deafen, webcam, or screen-share state changed.
    #[serde(rename = "voice.state")]
    VoiceStateUpdated(VoiceMember),
    /// Only the publisher hears about an explicit viewer change.
    #[serde(rename = "voice.watcher")]
    VoiceWatcher(crate::voice::VoiceWatcher),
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
            "user.deleted" => Event::UserDeleted(serde_json::from_value(data)?),
            "server.updated" => Event::ServerUpdated(serde_json::from_value(data)?),
            "role.created" => Event::RoleCreated(serde_json::from_value(data)?),
            "role.updated" => Event::RoleUpdated(serde_json::from_value(data)?),
            "role.deleted" => Event::RoleDeleted(serde_json::from_value(data)?),
            "category.created" => Event::CategoryCreated(serde_json::from_value(data)?),
            "category.updated" => Event::CategoryUpdated(serde_json::from_value(data)?),
            "category.deleted" => Event::CategoryDeleted(serde_json::from_value(data)?),
            "channel.created" => Event::ChannelCreated(serde_json::from_value(data)?),
            "channel.updated" => Event::ChannelUpdated(serde_json::from_value(data)?),
            "channel.deleted" => Event::ChannelDeleted(serde_json::from_value(data)?),
            "channel.permissions" => Event::ChannelPermissions(serde_json::from_value(data)?),
            "direct.updated" => Event::DirectUpdated(serde_json::from_value(data)?),
            "direct.historyChanged" => Event::DirectHistoryChanged(serde_json::from_value(data)?),
            "direct.removed" => Event::DirectRemoved(serde_json::from_value(data)?),
            "direct.blockChanged" => Event::DirectBlockChanged(serde_json::from_value(data)?),
            "channel.readState" => Event::ChannelReadState(serde_json::from_value(data)?),
            "channel.fileAccess" => Event::ChannelFileAccess(serde_json::from_value(data)?),
            "message.created" => Event::MessageCreated(serde_json::from_value(data)?),
            "message.updated" => Event::MessageUpdated(serde_json::from_value(data)?),
            "message.deleted" => Event::MessageDeleted(serde_json::from_value(data)?),
            "message.typing" => Event::MessageTyping(serde_json::from_value(data)?),
            "emoji.created" => Event::EmojiCreated(serde_json::from_value(data)?),
            "emoji.updated" => Event::EmojiUpdated(serde_json::from_value(data)?),
            "emoji.deleted" => Event::EmojiDeleted(serde_json::from_value(data)?),
            "voice.joined" => Event::VoiceJoined(serde_json::from_value(data)?),
            "voice.left" => Event::VoiceLeft(serde_json::from_value(data)?),
            "voice.state" => Event::VoiceStateUpdated(serde_json::from_value(data)?),
            "voice.watcher" => Event::VoiceWatcher(serde_json::from_value(data)?),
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

/// The id of something deleted or no longer visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deleted {
    pub id: i64,
}

/// The receiver's permissions in every private channel they can see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelPermissionsUpdate {
    pub channels: Vec<ChannelAccess>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChannelKind, ChannelPermission, FileRef, Me, PROTOCOL_VERSION};

    #[test]
    fn ready_distinguishes_an_older_server_from_an_empty_inbox() {
        let mut ready: Ready = serde_json::from_value(serde_json::json!({
            "protocolVersion": 1,
            "server": {"id":"s", "name":"n", "version":"1", "hasPassword":false, "allowNewUsers":true},
            "me": {"id":2, "identity":"m", "mustChangePassword":false, "totpEnabled":false}
        })).unwrap();
        assert_eq!(ready.directs, None);
        assert!(ready.blocked_user_ids.is_empty());
        assert!(
            serde_json::to_value(&ready)
                .unwrap()
                .get("directs")
                .is_none()
        );
        ready.directs = Some(vec![]);
        let wire = serde_json::to_value(&ready).unwrap();
        assert_eq!(wire["directs"], serde_json::json!([]));
        assert_eq!(serde_json::from_value::<Ready>(wire).unwrap(), ready);
    }

    #[test]
    fn every_variant_round_trips_through_from_parts() {
        let server = ServerInfo {
            id: "s".into(),
            name: "n".into(),
            description: None,
            version: "1".into(),
            has_password: false,
            allow_new_users: true,
            logo: None,
            separate_registration: true,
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
            avatar: None,
            banner: None,
        };
        let role = Role {
            id: 3,
            name: "r".into(),
            color: "#fff".into(),
            is_default: false,
            is_persistent: false,
            permissions: vec![crate::Permission::ManageRoles],
        };
        let category = Category {
            id: 1,
            name: "c".into(),
            position: 1,
        };
        let channel = Channel {
            id: 5,
            kind: ChannelKind::Text,
            name: "x".into(),
            topic: None,
            private: true,
            position: 0,
            category_id: Some(1),
            voice_bitrate: 96_000,
            voice_dtx: false,
        };
        let file = crate::FileRef {
            id: 8,
            name: "0190-a.png".into(),
            original_name: "a.png".into(),
            mime_type: "image/png".into(),
            size: 3,
            access_token: Some("t".into()),
        };
        let message = Message {
            id: 9,
            channel_id: 5,
            user_id: 2,
            content: "hi <@2> <:party:4>".into(),
            editable: true,
            created_at: 1,
            updated_at: None,
            files: vec![file.clone()],
            reactions: vec![crate::Reaction {
                user_id: 2,
                emoji: "👍".into(),
                created_at: 2,
            }],
            preview: Some(crate::LinkPreview {
                url: "https://example.org/a".into(),
                title: "A page".into(),
                site_name: Some("Example".into()),
                description: None,
                image: Some("/preview-image?url=x&sig=y".into()),
                video: true,
            }),
        };
        let emoji = Emoji {
            id: 4,
            name: "party".into(),
            file: FileRef {
                access_token: None,
                ..file
            },
            user_id: 2,
            created_at: 1,
        };
        let voice = VoiceMember {
            channel_id: 2,
            user_id: 2,
            state: crate::VoiceState {
                mic_muted: true,
                ..Default::default()
            },
        };
        let direct = DirectSummary {
            id: -3,
            kind: ChannelKind::Direct,
            name: None,
            member_ids: vec![2, 3],
            last_message_at: Some(4),
            created_at: 3,
        };
        let events = [
            Event::Ready(Box::new(Ready {
                protocol_version: PROTOCOL_VERSION,
                server: server.clone(),
                me: Me {
                    id: 2,
                    identity: "m".into(),
                    must_change_password: false,
                    reset_notices: vec![],
                    totp_enabled: false,
                },
                roles: vec![],
                members: vec![member.clone()],
                categories: vec![],
                channels: vec![],
                directs: Some(vec![direct]),
                blocked_user_ids: vec![4],
                channel_permissions: vec![],
                emojis: vec![],
                read_states: vec![ReadState {
                    channel_id: -3,
                    last_read_message_id: Some(-1),
                    unread_count: 0,
                }],
                voice: vec![],
            })),
            Event::DirectUpdated(DirectSummary {
                id: -2,
                kind: ChannelKind::GroupDirect,
                name: Some("group".into()),
                member_ids: vec![2, 3, 4],
                last_message_at: None,
                created_at: 5,
            }),
            Event::DirectHistoryChanged(ChannelIdParams { channel_id: -2 }),
            Event::DirectRemoved(Deleted { id: -2 }),
            Event::DirectBlockChanged(SetDirectBlockParams {
                user_id: 4,
                blocked: false,
            }),
            Event::UserCreated(member.clone()),
            Event::UserUpdated(member),
            Event::UserPresence(PresenceUpdate {
                user_id: 2,
                status: PresenceStatus::Away,
            }),
            Event::UserDeleted(Deleted { id: 2 }),
            Event::ServerUpdated(server),
            Event::RoleCreated(role.clone()),
            Event::RoleUpdated(role),
            Event::RoleDeleted(Deleted { id: 3 }),
            Event::CategoryCreated(category.clone()),
            Event::CategoryUpdated(category),
            Event::CategoryDeleted(Deleted { id: 1 }),
            Event::ChannelCreated(channel.clone()),
            Event::ChannelUpdated(channel),
            Event::ChannelDeleted(Deleted { id: 5 }),
            Event::ChannelPermissions(ChannelPermissionsUpdate {
                channels: vec![ChannelAccess {
                    channel_id: 5,
                    permissions: vec![ChannelPermission::ViewChannel],
                }],
            }),
            Event::ChannelReadState(ReadState {
                channel_id: 5,
                last_read_message_id: Some(9),
                unread_count: 0,
            }),
            Event::ChannelFileAccess(FileAccessChanged { channel_id: 5 }),
            Event::MessageCreated(message.clone()),
            Event::MessageUpdated(message),
            Event::MessageDeleted(MessageDeleted {
                id: 9,
                channel_id: 5,
            }),
            Event::MessageTyping(Typing {
                channel_id: 5,
                user_id: 2,
            }),
            Event::EmojiCreated(emoji.clone()),
            Event::EmojiUpdated(emoji),
            Event::EmojiDeleted(Deleted { id: 4 }),
            Event::VoiceJoined(voice),
            Event::VoiceLeft(VoiceLeft {
                channel_id: 2,
                user_id: 2,
            }),
            Event::VoiceStateUpdated(voice),
        ];
        for event in events {
            let wire = serde_json::to_value(&event).unwrap();
            assert_eq!(serde_json::from_value::<Event>(wire).unwrap(), event);
        }
    }
}
