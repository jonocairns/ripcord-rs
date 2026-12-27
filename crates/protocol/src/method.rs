use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// A request method: its wire name, its params (`p`), and its result (`ok`).
pub trait Method {
    const NAME: &'static str;
    type Params: Serialize + DeserializeOwned;
    type Output: Serialize + DeserializeOwned;
}

/// Params or a result with no fields. Encodes as `{}` and accepts `{}` or
/// `null`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Empty {}

impl<'de> Deserialize<'de> for Empty {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<serde::de::IgnoredAny>::deserialize(deserializer)?;
        Ok(Empty {})
    }
}

/// Passes every method type to the macro `$then`. Diagnostics and the wire
/// and e2e coverage tests read this list; `tests/wire.rs` fails when a
/// declared method is missing from it.
#[doc(hidden)]
#[macro_export]
macro_rules! each_method {
    ($then:ident) => {
        $then! {
            ChangePassword,
            SignOutEverywhere,
            TotpStatus,
            TotpSetup,
            TotpConfirm,
            TotpDisable,
            TotpRegenerateRecoveryCodes,
            ClaimOwnership,
            UpdateServerSettings,
            CreateInvite,
            ListInvites,
            DeleteInvite,
            CreateRole,
            UpdateRole,
            DeleteRole,
            SetDefaultRole,
            AddUserRole,
            RemoveUserRole,
            CreateCategory,
            UpdateCategory,
            DeleteCategory,
            ReorderCategories,
            CreateChannel,
            UpdateChannel,
            DeleteChannel,
            ReorderChannels,
            GetChannelOverrides,
            SetChannelOverride,
            DeleteChannelOverride,
            UpdateProfile,
            SetStatus,
            UnbanUser,
            DeleteUser,
            ResetUserPassword,
            ResetUserTotp,
            KickUser,
            BanUser,
            SendDirect,
            CreateGroup,
            RenameGroup,
            LeaveGroup,
            MarkDirectRead,
            SetDirectBlock,
            SendMessage,
            EditMessage,
            DeleteMessage,
            RemovePreview,
            ListMessages,
            ToggleReaction,
            RemoveReaction,
            SignalTyping,
            MarkChannelRead,
            RotateFileAccessToken,
            DeleteTempFile,
            DeleteAttachment,
            RefreshFileAccessTokens,
            CreateEmoji,
            RenameEmoji,
            DeleteEmoji,
            SetAvatar,
            SetBanner,
            SetServerLogo,
            GetStorageSettings,
            UpdateStorageSettings,
            GetVoiceAlerts,
            SetVoiceAlerts,
            GetPushSettings,
            SetPushSettings,
            VoiceJoin,
            VoiceRestoreOrJoin,
            VoiceLeave,
            VoiceUpdateState,
            VoiceWatch,
            VoiceWatchTrack,
        }
    };
}
