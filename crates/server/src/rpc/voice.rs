//! `voice.*` methods. The seats and grants live in `crate::voice`.

use ripcord_protocol::{
    Empty, ErrorCode, Permission, VoiceState,
    voice::{
        VoiceJoinOutput, VoiceJoinParams, VoiceUpdateStateParams, VoiceWatchParams,
        VoiceWatchTrackParams,
    },
};

use super::Ctx;
use crate::{
    access,
    error::{ApiError, ApiResult},
    voice::{self, TakeError},
};

pub async fn join(ctx: Ctx<'_>, p: VoiceJoinParams) -> ApiResult<VoiceJoinOutput> {
    take(ctx, p, false).await
}

pub async fn restore_or_join(ctx: Ctx<'_>, p: VoiceJoinParams) -> ApiResult<VoiceJoinOutput> {
    take(ctx, p, true).await
}

async fn take(
    (state, session): Ctx<'_>,
    p: VoiceJoinParams,
    restore: bool,
) -> ApiResult<VoiceJoinOutput> {
    state.limits.voice_join.check(
        &format!("user:{}", session.user_id),
        "Too many voice joins. Please slow down.",
    )?;
    let _visibility = state.visibility.read().await;
    super::account::require_current((state, session)).await?;
    access::require(
        &state.db.read,
        session.user_id,
        Permission::JoinVoiceChannels,
    )
    .await?;
    let taken = voice::take_seat(
        state,
        session.user_id,
        session.conn_id,
        session.client_instance_id.as_deref(),
        p.channel_id,
        p.mic_muted,
        p.sound_muted,
        restore,
    )
    .await?;
    let taken = match taken {
        // A hidden channel fails like a missing one, so it does not show.
        None => {
            return Err(ApiError::forbidden("Missing channel permission JOIN"));
        }
        Some(Err(TakeError::KickBlocked)) => {
            return Err(ApiError::forbidden(
                "Voice session restore is unavailable after a kick. Join voice again manually.",
            ));
        }
        Some(Err(TakeError::WrongChannel)) => {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "You are in another voice channel",
            ));
        }
        Some(Err(TakeError::HeldElsewhere)) => {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Another connection holds your voice seat",
            ));
        }
        Some(Ok(taken)) => taken,
    };
    let identity = voice::identity(session.user_id);
    let room = voice::room(p.channel_id);
    let token = state
        .voice
        .livekit
        .token(&identity, &room, &taken.sources, taken.incarnation)
        .map_err(|_| ApiError::internal("signing voice token"))?;
    if taken.started_call
        && let Some(alerts) = &state.alerts
    {
        alerts.enqueue(p.channel_id, session.user_id, taken.incarnation);
    }
    Ok(VoiceJoinOutput {
        channel_id: p.channel_id,
        token,
        identity,
        room,
        sources: taken.sources,
        members: taken.members,
        restored: taken.restored,
    })
}

pub async fn leave((state, session): Ctx<'_>) -> ApiResult<Empty> {
    if voice::leave(state, session.user_id, session.conn_id).await {
        Ok(Empty {})
    } else {
        Err(not_in_voice())
    }
}

pub async fn watch((state, session): Ctx<'_>, p: VoiceWatchParams) -> ApiResult<Empty> {
    voice::watch(
        state,
        session.user_id,
        session.conn_id,
        voice::Watch::Replace(p),
    );
    Ok(Empty {})
}

pub async fn watch_track((state, session): Ctx<'_>, p: VoiceWatchTrackParams) -> ApiResult<Empty> {
    voice::watch(
        state,
        session.user_id,
        session.conn_id,
        voice::Watch::Track(p),
    );
    Ok(Empty {})
}

pub async fn update_state(
    (state, session): Ctx<'_>,
    p: VoiceUpdateStateParams,
) -> ApiResult<VoiceState> {
    voice::update_state(
        state,
        session.user_id,
        session.conn_id,
        p.mic_muted,
        p.sound_muted,
    )
    .await
    .ok_or_else(not_in_voice)
}

fn not_in_voice() -> ApiError {
    ApiError::new(ErrorCode::BadRequest, "You are not in a voice channel")
}
