//! Messages, stored files, custom emoji, and read state.
//!
//! Message content is Markdown (CommonMark with GFM strikethrough; a single
//! newline is a line break). Two tokens extend it:
//!
//! - `<@userId>` mentions a member, such as `<@12>`.
//! - `<:name:emojiId>` shows a custom emoji, such as `<:party:3>`. Clients
//!   look the emoji up by id; the name is a fallback for emoji that were
//!   deleted, so renaming an emoji does not break old messages.
//!
//! Clients should render no raw HTML and load images only from the server.
//! Messages written by v2.8 are stored as HTML and served converted to the
//! same Markdown.

use serde::{Deserialize, Serialize};

/// A stored file: a message attachment, an avatar or banner, a custom emoji
/// image, or the server logo. Fetch it with `GET` [`FileRef::path`]; the
/// route supports `Range` requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRef {
    pub id: i64,
    /// The stored name, unique and unguessable.
    pub name: String,
    /// The name it was uploaded with, for display and downloads.
    pub original_name: String,
    pub mime_type: String,
    /// Bytes.
    pub size: i64,
    /// Legacy wire field only. Never add credentials to a file link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
}

impl FileRef {
    /// The URL path relative to the server's HTTP origin.
    pub fn path(&self) -> String {
        format!("/public/{}", percent_encode(&self.name))
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: i64,
    pub channel_id: i64,
    pub user_id: i64,
    /// Markdown with mention and custom emoji tokens (see the module docs).
    pub content: String,
    /// False for messages that cannot be edited, such as system messages.
    pub editable: bool,
    /// Epoch milliseconds.
    pub created_at: i64,
    /// Set once the message is edited.
    #[serde(default)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    pub files: Vec<FileRef>,
    /// One entry per user and emoji, oldest first.
    #[serde(default)]
    pub reactions: Vec<Reaction>,
    /// A card for the first link, which the server fetches after the message
    /// is sent or its link edited, then sends as `message.updated`. Absent
    /// while fetching, when the page has no title, or once the author removes
    /// it; the link in `content` works either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<LinkPreview>,
}

/// A link's page, as its Open Graph tags describe it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkPreview {
    /// The link as written in the message. Opening the card opens it.
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The page's image through the server, as a URL path relative to its
    /// HTTP origin, so viewers never contact the linked site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// The page is a video: show its image large, with a play mark.
    #[serde(default)]
    pub video: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reaction {
    pub user_id: i64,
    /// A Unicode emoji such as `👍`, or `<:name:emojiId>` for a custom one.
    /// Reactions with a custom emoji that was since deleted read `:name:`.
    pub emoji: String,
    pub created_at: i64,
}

/// A page of a channel's history, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagePage {
    pub messages: Vec<Message>,
    /// Pass as `before` for the next, older page; absent on the last page.
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageDeleted {
    pub id: i64,
    pub channel_id: i64,
}

/// A member is typing in a channel. Clients show it for a few seconds;
/// composers send `messages.typing` again about every 3 seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Typing {
    pub channel_id: i64,
    pub user_id: i64,
}

/// A custom emoji.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Emoji {
    pub id: i64,
    /// 2 to 32 of `a-z`, `0-9` and `_`, unique on the server.
    pub name: String,
    pub file: FileRef,
    /// Who added it.
    pub user_id: i64,
    pub created_at: i64,
}

/// The caller's read position in one channel.
///
/// A `message.created` from another member adds one unread in that channel;
/// `channel.readState` replaces the entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadState {
    pub channel_id: i64,
    #[serde(default)]
    pub last_read_message_id: Option<i64>,
    /// Messages from other members after the last read one.
    pub unread_count: i64,
    /// Newest unread text-channel message. Absent on older servers and in DMs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<UnreadPreview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadPreview {
    pub message_id: i64,
    pub user_id: i64,
    /// Bounded Markdown. Empty for an attachment without a caption.
    pub content: String,
}

impl UnreadPreview {
    pub fn new(message_id: i64, user_id: i64, content: &str) -> Self {
        Self {
            message_id,
            user_id,
            content: content.trim().chars().take(120).collect(),
        }
    }
}

/// A legacy channel key was rotated. Readers still need current access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAccessChanged {
    pub channel_id: i64,
}

/// What `POST /upload` returns: a temporary file the uploader attaches with
/// `messages.send` or uses as an emoji, avatar, banner, or logo. It is
/// deleted if unused for 5 minutes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempFile {
    pub id: String,
    pub original_name: String,
    pub size: i64,
    pub md5: String,
    /// Lowercase with the dot, such as `.png`, or empty.
    pub extension: String,
}

/// How uploads are limited. Sizes are bytes; a quota of 0 is unlimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageSettings {
    pub uploads_enabled: bool,
    /// The largest single upload.
    pub max_file_size: i64,
    /// All stored files together.
    pub quota: i64,
    /// One user's stored files together.
    pub quota_per_user: i64,
    pub overflow_action: StorageOverflowAction,
    /// Bytes counted against the server quota. Older servers omit this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_bytes: Option<i64>,
}

/// What a new file does when stored files would pass `quota`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageOverflowAction {
    /// Refuse the new file.
    Prevent,
    /// Delete the oldest message attachments until it fits.
    DeleteOldFiles,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_paths_encode_the_name_and_ignore_legacy_tokens() {
        let mut file = FileRef {
            id: 1,
            name: "0190-my file é.png".into(),
            original_name: "my file é.png".into(),
            mime_type: "image/png".into(),
            size: 3,
            access_token: None,
        };
        assert_eq!(file.path(), "/public/0190-my%20file%20%C3%A9.png");
        file.access_token = Some("ab12".into());
        assert_eq!(file.path(), "/public/0190-my%20file%20%C3%A9.png");
    }
}
