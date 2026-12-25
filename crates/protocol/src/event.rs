use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::Value;

use crate::{
    Category, Channel, ChannelAccess, DirectSummary, Emoji, FileAccessChanged, Member, Message,
    MessageDeleted, PresenceStatus, ReadState, Ready, Role, ServerInfo, Typing, VoiceLeft,
    VoiceMember,
    methods::{ChannelIdParams, SetDirectBlockParams},
};

/// Declares [`Event`] and its decoder from one list, so a variant cannot be
/// left out of the decoder. Serde's derive cannot fall back to `Unknown` for a
/// name whose payload it does not know.
macro_rules! events {
    ($($(#[$doc:meta])* $variant:ident($data:ty) = $name:literal,)*) => {
        /// A server event. On the wire `e` holds the name and `d` the payload.
        /// Clients decode names they do not know as [`Event::Unknown`].
        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[serde(tag = "e", content = "d")]
        pub enum Event {
            $($(#[$doc])* #[serde(rename = $name)] $variant($data),)*
            /// An event this client version does not know. Servers never send it.
            #[serde(skip)]
            Unknown,
        }

        impl Event {
            /// Every wire name this version knows.
            pub const NAMES: &[&str] = &[$($name),*];

            fn from_parts(name: &str, data: Value) -> Result<Event, serde_json::Error> {
                Ok(match name {
                    $($name => Event::$variant(serde_json::from_value(data)?),)*
                    _ => Event::Unknown,
                })
            }
        }
    };
}

events! {
    /// The starting snapshot, always the first event on a connection.
    Ready(Box<Ready>) = "ready",
    /// A user registered.
    UserCreated(Member) = "user.created",
    /// A user's public profile or roles changed.
    UserUpdated(Member) = "user.updated",
    /// A user came online, went offline, or changed their status.
    UserPresence(PresenceUpdate) = "user.presence",
    /// A user was deleted.
    UserDeleted(Deleted) = "user.deleted",
    /// Public server settings changed.
    ServerUpdated(ServerInfo) = "server.updated",
    RoleCreated(Role) = "role.created",
    /// A role's name, colour, permissions, or default flag changed.
    RoleUpdated(Role) = "role.updated",
    /// A role was deleted. Its members fall back to the default role, which
    /// arrives as `user.updated`.
    RoleDeleted(Deleted) = "role.deleted",
    CategoryCreated(Category) = "category.created",
    /// A category was renamed or moved.
    CategoryUpdated(Category) = "category.updated",
    /// A category was deleted, after a `channel.deleted` for each of its
    /// channels the receiver could see.
    CategoryDeleted(Deleted) = "category.deleted",
    /// The receiver can now see this channel: it was created, made public, or
    /// a grant opened it. Treat it as an upsert.
    ChannelCreated(Channel) = "channel.created",
    /// A channel the receiver can see changed.
    ChannelUpdated(Channel) = "channel.updated",
    /// The receiver can no longer see this channel: it was deleted, made
    /// private, or a grant was revoked. Drop it and everything in it.
    ChannelDeleted(Deleted) = "channel.deleted",
    /// The receiver's permissions in private channels changed. It replaces
    /// `Ready::channel_permissions` and arrives before the `channel.created`
    /// or `channel.deleted` events of the same change.
    ChannelPermissions(ChannelPermissionsUpdate) = "channel.permissions",
    /// Upsert the caller's conversation. Send before the first message or
    /// read event for a new conversation, and on name or membership changes.
    /// A deletion that changes the latest timestamp needs a fresh summary;
    /// a changed unread count needs the affected reader's `channel.readState`.
    DirectUpdated(DirectSummary) = "direct.updated",
    /// An account deletion removed messages or reactions across loaded pages.
    DirectHistoryChanged(ChannelIdParams) = "direct.historyChanged",
    /// The caller lost access. Drop the conversation and its read state.
    DirectRemoved(Deleted) = "direct.removed",
    /// The receiver blocked or unblocked someone on one of their devices.
    DirectBlockChanged(SetDirectBlockParams) = "direct.blockChanged",
    /// The receiver's read state in a channel changed: they read it on some
    /// connection, or the channel just became visible to them.
    ChannelReadState(ReadState) = "channel.readState",
    /// A channel's attachment tokens were rotated.
    ChannelFileAccess(FileAccessChanged) = "channel.fileAccess",
    /// A message was sent in a channel the receiver can see.
    MessageCreated(Message) = "message.created",
    /// A message was edited, a reaction was toggled, or an attachment was
    /// removed. Replace the whole message.
    MessageUpdated(Message) = "message.updated",
    MessageDeleted(MessageDeleted) = "message.deleted",
    MessageTyping(Typing) = "message.typing",
    EmojiCreated(Emoji) = "emoji.created",
    /// A custom emoji was renamed.
    EmojiUpdated(Emoji) = "emoji.updated",
    EmojiDeleted(Deleted) = "emoji.deleted",
    /// A user took a seat in a voice channel the receiver can see. Also sent
    /// for each member when a voice channel becomes visible.
    VoiceJoined(VoiceMember) = "voice.joined",
    /// A user left a voice channel, or was removed from it. The removed user
    /// gets it too, even after losing sight of the channel.
    VoiceLeft(VoiceLeft) = "voice.left",
    /// A voice member's mute, deafen, webcam, or screen-share state changed.
    VoiceStateUpdated(VoiceMember) = "voice.state",
    /// Only the publisher hears about an explicit viewer change.
    VoiceWatcher(crate::voice::VoiceWatcher) = "voice.watcher",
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
}
