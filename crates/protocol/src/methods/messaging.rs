//! Request methods for messages, files, custom emoji, images, and read state.
//! Channel-scoped events from these reach only members who can see the
//! channel.

use serde::{Deserialize, Serialize};

use crate::{
    Emoji, Empty, Member, Message, MessagePage, Method, ReadState, ServerInfo,
    StorageOverflowAction, StorageSettings,
};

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
