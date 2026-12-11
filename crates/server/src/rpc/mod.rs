//! Request dispatch for the WebSocket gateway. Each method is a type in
//! `ripcord_protocol::methods`; add a chunk's methods as arms in [`dispatch`]
//! and their handlers in a module here.

mod account;
mod admin;

use std::future::Future;

use ripcord_protocol::{ErrorCode, Method, methods::*};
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
        ClaimOwnership::NAME => {
            call::<ClaimOwnership, _, _>(params, |p| admin::claim_ownership(s, p)).await
        }
        UpdateServerSettings::NAME => {
            call::<UpdateServerSettings, _, _>(params, |p| admin::update_settings(s, p)).await
        }
        CreateInvite::NAME => {
            call::<CreateInvite, _, _>(params, |p| admin::create_invite(s, p)).await
        }
        KickUser::NAME => call::<KickUser, _, _>(params, |p| admin::kick(s, p)).await,
        BanUser::NAME => call::<BanUser, _, _>(params, |p| admin::ban(s, p)).await,
        _ => Err(ApiError::new(
            ErrorCode::UnknownMethod,
            format!("Unknown method {method}"),
        )),
    }
}

/// The handler's view of a request: the server and the calling connection.
type Ctx<'a> = (&'a AppState, &'a Session);
