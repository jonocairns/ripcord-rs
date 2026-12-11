use serde::{Deserialize, Serialize};

/// A global, role-level permission. The strings match the v2.8
/// `role_permissions.permission` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Permission {
    SendMessages,
    ReactToMessages,
    UploadFiles,
    JoinVoiceChannels,
    ShareScreen,
    EnableWebcam,
    ManageChannels,
    ManageChannelPermissions,
    ManageCategories,
    ManageRoles,
    ManageEmojis,
    ManageSettings,
    ManageUsers,
    ManageMessages,
    ManageStorage,
    ManageInvites,
    ManageUpdates,
    ManagePlugins,
    ExecutePluginCommands,
    /// A permission this client version does not know.
    #[serde(other)]
    Unknown,
}

impl Permission {
    pub const ALL: [Permission; 19] = [
        Permission::SendMessages,
        Permission::ReactToMessages,
        Permission::UploadFiles,
        Permission::JoinVoiceChannels,
        Permission::ShareScreen,
        Permission::EnableWebcam,
        Permission::ManageChannels,
        Permission::ManageChannelPermissions,
        Permission::ManageCategories,
        Permission::ManageRoles,
        Permission::ManageEmojis,
        Permission::ManageSettings,
        Permission::ManageUsers,
        Permission::ManageMessages,
        Permission::ManageStorage,
        Permission::ManageInvites,
        Permission::ManageUpdates,
        Permission::ManagePlugins,
        Permission::ExecutePluginCommands,
    ];

    /// What the Member role gets on a new server.
    pub const DEFAULT_MEMBER: [Permission; 6] = [
        Permission::JoinVoiceChannels,
        Permission::SendMessages,
        Permission::ReactToMessages,
        Permission::UploadFiles,
        Permission::ShareScreen,
        Permission::EnableWebcam,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Permission::SendMessages => "SEND_MESSAGES",
            Permission::ReactToMessages => "REACT_TO_MESSAGES",
            Permission::UploadFiles => "UPLOAD_FILES",
            Permission::JoinVoiceChannels => "JOIN_VOICE_CHANNELS",
            Permission::ShareScreen => "SHARE_SCREEN",
            Permission::EnableWebcam => "ENABLE_WEBCAM",
            Permission::ManageChannels => "MANAGE_CHANNELS",
            Permission::ManageChannelPermissions => "MANAGE_CHANNEL_PERMISSIONS",
            Permission::ManageCategories => "MANAGE_CATEGORIES",
            Permission::ManageRoles => "MANAGE_ROLES",
            Permission::ManageEmojis => "MANAGE_EMOJIS",
            Permission::ManageSettings => "MANAGE_SETTINGS",
            Permission::ManageUsers => "MANAGE_USERS",
            Permission::ManageMessages => "MANAGE_MESSAGES",
            Permission::ManageStorage => "MANAGE_STORAGE",
            Permission::ManageInvites => "MANAGE_INVITES",
            Permission::ManageUpdates => "MANAGE_UPDATES",
            Permission::ManagePlugins => "MANAGE_PLUGINS",
            Permission::ExecutePluginCommands => "EXECUTE_PLUGIN_COMMANDS",
            Permission::Unknown => "UNKNOWN",
        }
    }

    /// Parses a stored permission string; `None` for strings no version knows.
    pub fn parse(value: &str) -> Option<Permission> {
        Permission::ALL.into_iter().find(|p| p.as_str() == value)
    }
}

/// A per-channel permission, resolved from channel overrides on private
/// channels. Public channels grant every channel permission. The strings
/// match the v2.8 `channel_*_permissions.permission` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChannelPermission {
    ViewChannel,
    SendMessages,
    Join,
    Speak,
    ShareScreen,
    Webcam,
    /// A permission this client version does not know.
    #[serde(other)]
    Unknown,
}

impl ChannelPermission {
    pub const ALL: [ChannelPermission; 6] = [
        ChannelPermission::ViewChannel,
        ChannelPermission::SendMessages,
        ChannelPermission::Join,
        ChannelPermission::Speak,
        ChannelPermission::ShareScreen,
        ChannelPermission::Webcam,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ChannelPermission::ViewChannel => "VIEW_CHANNEL",
            ChannelPermission::SendMessages => "SEND_MESSAGES",
            ChannelPermission::Join => "JOIN",
            ChannelPermission::Speak => "SPEAK",
            ChannelPermission::ShareScreen => "SHARE_SCREEN",
            ChannelPermission::Webcam => "WEBCAM",
            ChannelPermission::Unknown => "UNKNOWN",
        }
    }

    /// Parses a stored permission string; `None` for strings no version knows.
    pub fn parse(value: &str) -> Option<ChannelPermission> {
        ChannelPermission::ALL
            .into_iter()
            .find(|p| p.as_str() == value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_permission_as_str_matches_the_serde_name() {
        for permission in ChannelPermission::ALL {
            assert_eq!(
                serde_json::to_value(permission).unwrap(),
                permission.as_str()
            );
            assert_eq!(
                ChannelPermission::parse(permission.as_str()),
                Some(permission)
            );
        }
    }

    #[test]
    fn as_str_matches_the_serde_name() {
        for permission in Permission::ALL {
            assert_eq!(
                serde_json::to_value(permission).unwrap(),
                permission.as_str()
            );
            assert_eq!(Permission::parse(permission.as_str()), Some(permission));
        }
        assert_eq!(
            serde_json::from_str::<Permission>("\"MANAGE_GALAXY\"").unwrap(),
            Permission::Unknown
        );
    }
}
