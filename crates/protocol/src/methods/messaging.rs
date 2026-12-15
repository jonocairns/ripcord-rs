//! Request methods for messages, files, custom emoji, images, and read state.
//! Channel-scoped events from these reach only members who can see the
//! channel.
//!
//! DMs share `messages.*` using negative channel and message ids. Only
//! current participants have access; `MANAGE_MESSAGES` never permits editing
//! or deleting another participant's messages or attachments. Use
//! `directs.markRead` rather than `channels.markRead` in DMs.
//!
//! A block in either direction makes one-to-one sends, edits, typing and
//! reaction toggles fail with `Forbidden`. Either participant can still
//! remove their own reaction. Creating a group containing any blocked
//! pair also fails with `Forbidden`, without identifying the pair. Existing
//! groups are unaffected. DM sends with files are currently rejected.

use serde::{Deserialize, Serialize};

use crate::{
    DirectSummary, Emoji, Empty, Member, Message, MessagePage, Method, ReadState, ServerInfo,
    StorageOverflowAction, StorageSettings,
};

method!(
    /// Send to a peer, creating the one-to-one conversation only on success.
    /// Needs `SEND_MESSAGES`, like `messages.send` in an existing DM.
    SendDirect, "directs.send", SendDirectParams => Message
);
method!(
    /// Always starts a new group, without copying any history.
    CreateGroup, "directs.createGroup", CreateGroupParams => DirectSummary
);
method!(
    /// Any group participant can change or clear the name.
    RenameGroup, "directs.renameGroup", RenameGroupParams => DirectSummary
);
method!(
    /// The caller's sessions get `direct.removed`, the rest `direct.updated`.
    LeaveGroup, "directs.leaveGroup", LeaveGroupParams => Empty
);
method!(
    /// Advance only through the message seen. The caller's sessions alone
    /// get `channel.readState`.
    MarkDirectRead, "directs.markRead", MarkDirectReadParams => ReadState
);
method!(
    /// Change the caller's outgoing block. Only their own connections get
    /// `direct.blockChanged`. Existing groups are not affected.
    SetDirectBlock, "directs.setBlock", SetDirectBlockParams => Empty
);

method!(
    /// Needs `SEND_MESSAGES` globally and in the channel; 60 sends and edits
    /// per minute. `files` are temporary file ids from `POST /upload`, which
    /// become the message's attachments. Viewers get `message.created`.
    SendMessage, "messages.send", SendMessageParams => Message
);
method!(
    /// The author or a `MANAGE_MESSAGES` holder, with `SEND_MESSAGES` in the
    /// channel. Viewers get `message.updated`.
    EditMessage, "messages.edit", EditMessageParams => Message
);
method!(
    /// The author or a `MANAGE_MESSAGES` holder, with `VIEW_CHANNEL`. Deletes
    /// its attachments too. Viewers get `message.deleted`.
    DeleteMessage, "messages.delete", MessageIdParams => Empty
);
method!(
    /// Removes the message's link preview for good, even if the link is
    /// edited later. The author or a `MANAGE_MESSAGES` holder, with
    /// `VIEW_CHANNEL`. Viewers get `message.updated`.
    RemovePreview, "messages.removePreview", MessageIdParams => Message
);
method!(
    /// A page of history, newest first. Needs `VIEW_CHANNEL`. Leaves read
    /// state alone; use `channels.markRead`.
    ListMessages, "messages.list", ListMessagesParams => MessagePage
);
method!(
    /// Adds the caller's reaction, or removes it if present. Needs
    /// `REACT_TO_MESSAGES` and `VIEW_CHANNEL`; 120 per minute. Viewers get
    /// `message.updated`.
    ToggleReaction, "messages.toggleReaction", ToggleReactionParams => Message
);
method!(
    /// Removes only the caller's reaction. Same permissions as toggling,
    /// except a pair block is allowed. A repeat returns the current message
    /// without adding a reaction or publishing another update.
    RemoveReaction, "messages.removeReaction", ToggleReactionParams => Message
);
method!(
    /// Needs `SEND_MESSAGES` globally and in the channel. Viewers get
    /// `message.typing`; nothing is stored.
    SignalTyping, "messages.typing", TypingParams => Empty
);
method!(
    /// Marks the channel read up to its newest message. Needs `VIEW_CHANNEL`.
    /// The caller's connections get `channel.readState`.
    MarkChannelRead, "channels.markRead", MarkReadParams => ReadState
);
method!(
    /// Replaces the channel's attachment signing key, so links handed out
    /// before stop working in private channels. Needs `MANAGE_CHANNELS`, and
    /// `VIEW_CHANNEL` on private channels. Viewers get `channel.fileAccess`.
    RotateFileAccessToken, "channels.rotateFileAccessToken", RotateFileAccessParams => Empty
);
method!(
    /// Deletes one of the caller's temporary uploads.
    DeleteTempFile, "files.deleteTemporary", TempFileIdParams => Empty
);
method!(
    /// Removes an attachment: the message author or a `MANAGE_MESSAGES`
    /// holder, with `VIEW_CHANNEL`. Viewers get `message.updated`, or
    /// `message.deleted` when the message has no text or files left.
    DeleteAttachment, "files.delete", FileIdParams => Empty
);
method!(
    /// Signs attachments again, after a rotation or for links held a long
    /// time. At most 100 ids; ids that are not attachments in a channel the
    /// caller can see are left out.
    RefreshFileAccessTokens, "files.refreshAccessTokens", RefreshAccessTokensParams => Vec<FileAccessToken>
);
method!(
    /// Adds a custom emoji from a temporary upload. Needs `MANAGE_EMOJIS`.
    /// Everyone gets `emoji.created`.
    CreateEmoji, "emojis.create", CreateEmojiParams => Emoji
);
method!(
    /// Renames a custom emoji. Needs `MANAGE_EMOJIS`. Everyone gets
    /// `emoji.updated`.
    RenameEmoji, "emojis.rename", RenameEmojiParams => Emoji
);
method!(
    /// Needs `MANAGE_EMOJIS`. Everyone gets `emoji.deleted`; messages keep
    /// the emoji's token, and its reactions read `:name:`.
    DeleteEmoji, "emojis.delete", EmojiIdParams => Empty
);
method!(
    /// Sets the caller's avatar from a temporary upload of at most 20 MB, or
    /// removes it when `fileId` is absent. Everyone gets `user.updated`.
    SetAvatar, "users.setAvatar", SetImageParams => Member
);
method!(
    /// Like `users.setAvatar`, for the profile banner.
    SetBanner, "users.setBanner", SetImageParams => Member
);
method!(
    /// Sets or removes the server logo. Needs `MANAGE_SETTINGS`. Everyone
    /// gets `server.updated`.
    SetServerLogo, "server.setLogo", SetImageParams => ServerInfo
);
method!(
    /// Needs `MANAGE_STORAGE` or `MANAGE_SETTINGS`.
    GetStorageSettings, "server.getStorage", Empty => StorageSettings
);
method!(
    /// Needs `MANAGE_STORAGE` or `MANAGE_SETTINGS`. Absent fields stay
    /// unchanged.
    UpdateStorageSettings, "server.updateStorage", UpdateStorageParams => StorageSettings
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendDirectParams {
    pub peer_id: i64,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGroupParams {
    /// Two to nine distinct participants, excluding the caller.
    pub user_ids: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameGroupParams {
    pub channel_id: i64,
    /// Absent clears the group name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaveGroupParams {
    pub channel_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkDirectReadParams {
    pub channel_id: i64,
    pub message_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDirectBlockParams {
    pub user_id: i64,
    pub blocked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageParams {
    pub channel_id: i64,
    /// Markdown, at most 4000 characters. May be empty when `files` is not.
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditMessageParams {
    pub message_id: i64,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageIdParams {
    pub message_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListMessagesParams {
    pub channel_id: i64,
    /// `MessagePage::next_cursor` from the previous page; absent for the
    /// newest page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// 1 or more, default and maximum 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToggleReactionParams {
    pub message_id: i64,
    /// A Unicode emoji, or `<:name:emojiId>` for a custom one.
    pub emoji: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypingParams {
    pub channel_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkReadParams {
    pub channel_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RotateFileAccessParams {
    pub channel_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempFileIdParams {
    /// `TempFile::id`.
    pub file_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileIdParams {
    pub file_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshAccessTokensParams {
    pub file_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAccessToken {
    pub file_id: i64,
    pub access_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateEmojiParams {
    /// A temporary file id from `POST /upload`.
    pub file_id: String,
    /// 2 to 32 of `a-z`, `0-9` and `_`.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameEmojiParams {
    pub emoji_id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmojiIdParams {
    pub emoji_id: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetImageParams {
    /// A temporary file id from `POST /upload`; absent removes the image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStorageParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploads_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_file_size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_per_user: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow_action: Option<StorageOverflowAction>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn direct_requests_keep_negative_ids_and_distinguish_a_cleared_name() {
        let send: SendDirectParams = from_value(json!({"peerId": 8, "content": "hi"})).unwrap();
        assert!(send.files.is_empty());
        let create: CreateGroupParams = from_value(json!({"userIds": [8, 9]})).unwrap();
        assert_eq!(create.user_ids, [8, 9]);
        let rename: RenameGroupParams = from_value(json!({"channelId": -1})).unwrap();
        assert_eq!(rename.name, None);
        let seen = MarkDirectReadParams {
            channel_id: -1,
            message_id: i64::MIN,
        };
        let wire = to_value(seen).unwrap();
        assert_eq!(wire, json!({"channelId": -1, "messageId": i64::MIN}));
        assert_eq!(from_value::<MarkDirectReadParams>(wire).unwrap(), seen);
    }
}
