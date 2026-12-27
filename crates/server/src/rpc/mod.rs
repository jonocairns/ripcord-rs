//! Request dispatch for the WebSocket gateway. Each method is a type in
//! `ripcord_protocol::methods`; add a chunk's methods as arms in [`dispatch`]
//! and their handlers in a module here.

mod account;
mod admin;
mod channels;
pub(crate) mod directs;
mod media;
mod messages;
mod push;
mod roles;
mod users;
mod voice;

use std::future::Future;

use ripcord_protocol::{
    ErrorCode, Method,
    methods::*,
    voice::{
        VoiceJoin, VoiceLeave, VoiceRestoreOrJoin, VoiceUpdateState, VoiceWatch, VoiceWatchTrack,
    },
};
use serde_json::Value;

use crate::{
    error::{ApiError, ApiResult},
    gateway::Session,
    state::AppState,
};

async fn call<M, F, Fut>(params: Value, handler: F) -> ApiResult<Value>
where
    M: Method,
    F: FnOnce(M::Params) -> Fut,
    Fut: Future<Output = ApiResult<M::Output>>,
{
    let params: M::Params = serde_json::from_value(params)
        .map_err(|e| ApiError::new(ErrorCode::BadRequest, format!("Invalid params: {e}")))?;
    let output = handler(params).await?;
    Ok(serde_json::to_value(output).expect("outputs serialize"))
}

pub async fn dispatch(
    state: &AppState,
    session: &Session,
    must_change_password: bool,
    method: &str,
    params: Value,
) -> ApiResult<Value> {
    if must_change_password && method != ChangePassword::NAME {
        return Err(ApiError::forbidden(
            "You must change your password before continuing",
        ));
    }
    let s = (state, session);
    match method {
        SignOutEverywhere::NAME => {
            call::<SignOutEverywhere, _, _>(params, |_| account::sign_out_everywhere(s)).await
        }
        ChangePassword::NAME => {
            call::<ChangePassword, _, _>(params, |p| account::change_password(s, p)).await
        }
        TotpStatus::NAME => call::<TotpStatus, _, _>(params, |_| account::totp_status(s)).await,
        TotpSetup::NAME => call::<TotpSetup, _, _>(params, |p| account::totp_setup(s, p)).await,
        TotpConfirm::NAME => {
            call::<TotpConfirm, _, _>(params, |p| account::totp_confirm(s, p)).await
        }
        TotpDisable::NAME => {
            call::<TotpDisable, _, _>(params, |p| account::totp_disable(s, p)).await
        }
        TotpRegenerateRecoveryCodes::NAME => {
            call::<TotpRegenerateRecoveryCodes, _, _>(params, |p| account::totp_regenerate(s, p))
                .await
        }
        ClaimOwnership::NAME => Err(ApiError::forbidden(
            "Use a new Owner code when creating an account",
        )),
        UpdateServerSettings::NAME => {
            call::<UpdateServerSettings, _, _>(params, |p| admin::update_settings(s, p)).await
        }
        CreateInvite::NAME => {
            call::<CreateInvite, _, _>(params, |p| admin::create_invite(s, p)).await
        }
        ListInvites::NAME => call::<ListInvites, _, _>(params, |_| admin::list_invites(s)).await,
        DeleteInvite::NAME => {
            call::<DeleteInvite, _, _>(params, |p| admin::delete_invite(s, p)).await
        }
        KickUser::NAME => call::<KickUser, _, _>(params, |p| admin::kick(s, p)).await,
        BanUser::NAME => call::<BanUser, _, _>(params, |p| admin::ban(s, p)).await,
        UnbanUser::NAME => call::<UnbanUser, _, _>(params, |p| users::unban(s, p)).await,
        DeleteUser::NAME => call::<DeleteUser, _, _>(params, |p| users::delete(s, p)).await,
        ResetUserPassword::NAME => {
            call::<ResetUserPassword, _, _>(params, |p| users::reset_password(s, p)).await
        }
        ResetUserTotp::NAME => {
            call::<ResetUserTotp, _, _>(params, |p| users::reset_totp(s, p)).await
        }
        UpdateProfile::NAME => {
            call::<UpdateProfile, _, _>(params, |p| users::update_profile(s, p)).await
        }
        SetStatus::NAME => call::<SetStatus, _, _>(params, |p| users::set_status(s, p)).await,

        CreateRole::NAME => call::<CreateRole, _, _>(params, |_| roles::create(s)).await,
        UpdateRole::NAME => call::<UpdateRole, _, _>(params, |p| roles::update(s, p)).await,
        DeleteRole::NAME => call::<DeleteRole, _, _>(params, |p| roles::delete(s, p)).await,
        SetDefaultRole::NAME => {
            call::<SetDefaultRole, _, _>(params, |p| roles::set_default(s, p)).await
        }
        AddUserRole::NAME => call::<AddUserRole, _, _>(params, |p| roles::add_to_user(s, p)).await,
        RemoveUserRole::NAME => {
            call::<RemoveUserRole, _, _>(params, |p| roles::remove_from_user(s, p)).await
        }

        CreateCategory::NAME => {
            call::<CreateCategory, _, _>(params, |p| channels::create_category(s, p)).await
        }
        UpdateCategory::NAME => {
            call::<UpdateCategory, _, _>(params, |p| channels::update_category(s, p)).await
        }
        DeleteCategory::NAME => {
            call::<DeleteCategory, _, _>(params, |p| channels::delete_category(s, p)).await
        }
        ReorderCategories::NAME => {
            call::<ReorderCategories, _, _>(params, |p| channels::reorder_categories(s, p)).await
        }
        CreateChannel::NAME => {
            call::<CreateChannel, _, _>(params, |p| channels::create_channel(s, p)).await
        }
        UpdateChannel::NAME => {
            call::<UpdateChannel, _, _>(params, |p| channels::update_channel(s, p)).await
        }
        DeleteChannel::NAME => {
            call::<DeleteChannel, _, _>(params, |p| channels::delete_channel(s, p)).await
        }
        ReorderChannels::NAME => {
            call::<ReorderChannels, _, _>(params, |p| channels::reorder_channels(s, p)).await
        }
        GetChannelOverrides::NAME => {
            call::<GetChannelOverrides, _, _>(params, |p| channels::get_overrides(s, p)).await
        }
        SetChannelOverride::NAME => {
            call::<SetChannelOverride, _, _>(params, |p| channels::set_override(s, p)).await
        }
        DeleteChannelOverride::NAME => {
            call::<DeleteChannelOverride, _, _>(params, |p| channels::delete_override(s, p)).await
        }
        SetDirectBlock::NAME => {
            call::<SetDirectBlock, _, _>(params, |p| directs::block(s, p)).await
        }
        SendDirect::NAME => call::<SendDirect, _, _>(params, |p| directs::first_send(s, p)).await,
        CreateGroup::NAME => {
            call::<CreateGroup, _, _>(params, |p| directs::create_group(s, p)).await
        }
        RenameGroup::NAME => {
            call::<RenameGroup, _, _>(params, |p| directs::rename_group(s, p)).await
        }
        LeaveGroup::NAME => call::<LeaveGroup, _, _>(params, |p| directs::leave_group(s, p)).await,
        MarkDirectRead::NAME => {
            call::<MarkDirectRead, _, _>(params, |p| directs::mark_read(s, p)).await
        }
        SendMessage::NAME => call::<SendMessage, _, _>(params, |p| messages::send(s, p)).await,
        EditMessage::NAME => call::<EditMessage, _, _>(params, |p| messages::edit(s, p)).await,
        DeleteMessage::NAME => {
            call::<DeleteMessage, _, _>(params, |p| messages::delete(s, p)).await
        }
        RemovePreview::NAME => {
            call::<RemovePreview, _, _>(params, |p| messages::remove_preview(s, p)).await
        }
        ListMessages::NAME => call::<ListMessages, _, _>(params, |p| messages::list(s, p)).await,
        ToggleReaction::NAME => {
            call::<ToggleReaction, _, _>(params, |p| messages::change_reaction(s, p, false)).await
        }
        RemoveReaction::NAME => {
            call::<RemoveReaction, _, _>(params, |p| messages::change_reaction(s, p, true)).await
        }
        SignalTyping::NAME => call::<SignalTyping, _, _>(params, |p| messages::typing(s, p)).await,
        MarkChannelRead::NAME => {
            call::<MarkChannelRead, _, _>(params, |p| messages::mark_read(s, p)).await
        }
        RotateFileAccessToken::NAME => {
            call::<RotateFileAccessToken, _, _>(params, |p| messages::rotate_file_access(s, p))
                .await
        }
        DeleteTempFile::NAME => {
            call::<DeleteTempFile, _, _>(params, |p| messages::delete_temp(s, p)).await
        }
        DeleteAttachment::NAME => {
            call::<DeleteAttachment, _, _>(params, |p| messages::delete_attachment(s, p)).await
        }
        RefreshFileAccessTokens::NAME => {
            call::<RefreshFileAccessTokens, _, _>(params, |p| messages::refresh_access_tokens(s, p))
                .await
        }
        CreateEmoji::NAME => call::<CreateEmoji, _, _>(params, |p| media::create_emoji(s, p)).await,
        RenameEmoji::NAME => call::<RenameEmoji, _, _>(params, |p| media::rename_emoji(s, p)).await,
        DeleteEmoji::NAME => call::<DeleteEmoji, _, _>(params, |p| media::delete_emoji(s, p)).await,
        SetAvatar::NAME => call::<SetAvatar, _, _>(params, |p| media::set_avatar(s, p)).await,
        SetBanner::NAME => call::<SetBanner, _, _>(params, |p| media::set_banner(s, p)).await,
        SetServerLogo::NAME => call::<SetServerLogo, _, _>(params, |p| media::set_logo(s, p)).await,
        GetStorageSettings::NAME => {
            call::<GetStorageSettings, _, _>(params, |_| media::get_storage(s)).await
        }
        UpdateStorageSettings::NAME => {
            call::<UpdateStorageSettings, _, _>(params, |p| media::update_storage(s, p)).await
        }
        GetVoiceAlerts::NAME => {
            call::<GetVoiceAlerts, _, _>(params, |p| push::get_voice(s, p)).await
        }
        SetVoiceAlerts::NAME => {
            call::<SetVoiceAlerts, _, _>(params, |p| push::set_voice(s, p)).await
        }
        GetPushSettings::NAME => call::<GetPushSettings, _, _>(params, |p| push::get(s, p)).await,
        SetPushSettings::NAME => call::<SetPushSettings, _, _>(params, |p| push::set(s, p)).await,
        VoiceJoin::NAME => call::<VoiceJoin, _, _>(params, |p| voice::join(s, p)).await,
        VoiceRestoreOrJoin::NAME => {
            call::<VoiceRestoreOrJoin, _, _>(params, |p| voice::restore_or_join(s, p)).await
        }
        VoiceLeave::NAME => call::<VoiceLeave, _, _>(params, |_| voice::leave(s)).await,
        VoiceWatch::NAME => call::<VoiceWatch, _, _>(params, |p| voice::watch(s, p)).await,
        VoiceWatchTrack::NAME => {
            call::<VoiceWatchTrack, _, _>(params, |p| voice::watch_track(s, p)).await
        }
        VoiceUpdateState::NAME => {
            call::<VoiceUpdateState, _, _>(params, |p| voice::update_state(s, p)).await
        }
        _ => Err(ApiError::new(
            ErrorCode::UnknownMethod,
            format!("Unknown method {method}"),
        )),
    }
}

/// The handler's view of a request: the server and the calling connection.
type Ctx<'a> = (&'a AppState, &'a Session);

/// Fails with `bad_request` on `field` unless `value` has `min` to `max`
/// characters.
fn check_len(field: &str, value: &str, min: usize, max: usize) -> ApiResult<()> {
    if (min..=max).contains(&value.chars().count()) {
        Ok(())
    } else {
        Err(ApiError::field(
            ErrorCode::BadRequest,
            field,
            format!("{field} must be {min} to {max} characters"),
        ))
    }
}
