//! Voice seats and their LiveKit grants. See `ripcord_protocol::voice` for
//! what clients see.
//!
//! The server keeps one seat per user, bound to the WebSocket connection that
//! took it. Each seat records the LiveKit sources its user may publish, which
//! come from the same permission rules as everything else:
//!
//! - joining needs `JOIN_VOICE_CHANNELS` and the channel's `JOIN`;
//! - the microphone needs the channel's `SPEAK`;
//! - the screen share and its audio need `SHARE_SCREEN`, globally and in the
//!   channel; the camera needs `ENABLE_WEBCAM` and the channel's `WEBCAM`.
//!
//! [`revalidate`] runs after every change that can alter those and updates
//! live LiveKit grants, or removes the user when they lost `JOIN`.
//!
//! When the connection ends the seat waits [`GRACE`] for a reconnect to take
//! it back with `voice.restoreOrJoin`; kicks and bans end it at once and
//! block restores for [`KICK_BLOCK`].

pub mod alerts;
mod apns;
mod fcm;
pub mod livekit;

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
};
use ripcord_protocol::{
    Channel, ChannelKind, ChannelOverride, ChannelPermission, Event, MemberGrants, Permission,
    VoiceLeft, VoiceMember, VoiceSource, VoiceState, close,
    voice::{VoiceWatchParams, VoiceWatchTrackParams, VoiceWatcher},
};

use crate::{
    access::{self, Viewers},
    gateway::ConnId,
    state::{AppState, SharedState},
    store,
};

/// How long a seat outlives its connection.
pub const GRACE: Duration = Duration::from_secs(60);
/// How long a kick blocks `voice.restoreOrJoin`.
pub const KICK_BLOCK: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Connection {
    Open(ConnId),
    /// Only this connection's timer may expire the seat. A restore keeps
    /// the seat's incarnation but a later disconnect has a different id.
    Grace(ConnId),
}

#[derive(Debug, Clone)]
struct Seat {
    channel_id: i64,
    state: VoiceState,
    sources: Vec<VoiceSource>,
    conn: Connection,
    /// The `clientInstanceId` of the connection that took the seat. Another
    /// connection with the same id may restore it while `conn` is still
    /// open, as after a network drop the server has not noticed yet.
    instance: Option<String>,
    /// Changes on join, not restore, so permission and video updates in
    /// flight still apply to the same seat.
    incarnation: u64,
    /// The published camera and screen tracks by LiveKit track id, each with
    /// whether it is muted. `webcam_enabled` and `sharing_screen` mean an
    /// unmuted track of that source, so a client that keeps its share
    /// published and mutes it shows as not sharing.
    video: Video,
    /// When a webhook last changed `video`, so an older poll leaves it alone.
    video_at: Instant,
    screen_generation: u64,
    camera_generation: u64,
    watching: HashSet<Audience>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Audience {
    publisher: i64,
    seat: u64,
    source: VoiceSource,
    /// Only legacy camera viewers survive camera toggles. Grid viewers
    /// select a specific broadcast, even if the publisher reuses its SID.
    generation: Option<u64>,
}

type Video = HashMap<String, (VoiceSource, bool)>;

impl Seat {
    fn audience(&self, publisher: i64, source: VoiceSource, legacy: bool) -> Option<Audience> {
        let generation = match source {
            VoiceSource::ScreenShare if self.state.sharing_screen => Some(self.screen_generation),
            VoiceSource::Camera if self.state.webcam_enabled => {
                (!legacy).then_some(self.camera_generation)
            }
            _ => return None,
        };
        Some(Audience {
            publisher,
            seat: self.incarnation,
            source,
            generation,
        })
    }

    fn held_elsewhere(&self, conn: ConnId) -> bool {
        matches!(self.conn, Connection::Open(id) if id != conn)
    }

    /// Sets the state's video flags from `video`; true if they changed.
    fn sync_video(&mut self) -> bool {
        let live = |source| self.video.values().any(|&(s, muted)| s == source && !muted);
        let (webcam, sharing) = (live(VoiceSource::Camera), live(VoiceSource::ScreenShare));
        let before = self.state;
        if !before.sharing_screen && sharing {
            self.screen_generation += 1;
        }
        if !before.webcam_enabled && webcam {
            self.camera_generation += 1;
        }
        self.state.webcam_enabled = webcam;
        self.state.sharing_screen = sharing;
        self.state != before
    }
}

/// The camera and screen tracks among a participant's tracks.
fn video_tracks(tracks: &[livekit_protocol::TrackInfo]) -> Video {
    tracks
        .iter()
        .filter_map(|t| Some((t.sid.clone(), (video_source(t.source)?, t.muted))))
        .collect()
}

fn video_source(source: i32) -> Option<VoiceSource> {
    match livekit_protocol::TrackSource::try_from(source) {
        Ok(livekit_protocol::TrackSource::Camera) => Some(VoiceSource::Camera),
        Ok(livekit_protocol::TrackSource::ScreenShare) => Some(VoiceSource::ScreenShare),
        _ => None,
    }
}

pub struct Voice {
    pub livekit: Arc<livekit::LiveKit>,
    seats: Mutex<HashMap<i64, Seat>>,
    kick_blocks: Mutex<HashMap<i64, Instant>>,
    next_incarnation: AtomicU64,
}

pub fn identity(user_id: i64) -> String {
    format!("user-{user_id}")
}

pub fn room(channel_id: i64) -> String {
    format!("voice-{channel_id}")
}

fn parse_id(value: &str, prefix: &str) -> Option<i64> {
    value.strip_prefix(prefix)?.parse().ok()
}

/// What a member may publish in a channel, or `None` if they cannot join it.
pub fn allowed_sources(
    grants: &MemberGrants,
    channel: &Channel,
    overrides: &[ChannelOverride],
) -> Option<Vec<VoiceSource>> {
    let channel_has = |p| grants.has_channel(channel.private, overrides, p);
    if channel.kind != ChannelKind::Voice
        || !grants.has(Permission::JoinVoiceChannels)
        || !channel_has(ChannelPermission::Join)
    {
        return None;
    }
    let mut sources = Vec::new();
    if channel_has(ChannelPermission::Speak) {
        sources.push(VoiceSource::Microphone);
    }
    if grants.has(Permission::EnableWebcam) && channel_has(ChannelPermission::Webcam) {
        sources.push(VoiceSource::Camera);
    }
    if grants.has(Permission::ShareScreen) && channel_has(ChannelPermission::ShareScreen) {
        sources.extend([VoiceSource::ScreenShare, VoiceSource::ScreenShareAudio]);
    }
    Some(sources)
}

/// Joins or restores, as seen by the caller.
pub struct Taken {
    pub incarnation: u64,
    pub started_call: bool,
    pub sources: Vec<VoiceSource>,
    pub members: Vec<VoiceMember>,
    pub restored: bool,
    /// Events to publish, each with the channel it is about.
    events: Vec<(i64, Event)>,
}

/// Why a seat could not be taken.
pub enum TakeError {
    KickBlocked,
    WrongChannel,
    HeldElsewhere,
}

impl Voice {
    pub fn new(data_dir: &std::path::Path) -> anyhow::Result<Voice> {
        Ok(Voice {
            livekit: Arc::new(livekit::LiveKit::new(data_dir)?),
            seats: Mutex::default(),
            kick_blocks: Mutex::default(),
            next_incarnation: AtomicU64::new(1),
        })
    }

    fn seats(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Seat>> {
        self.seats.lock().expect("voice lock")
    }

    pub fn is_empty(&self) -> bool {
        self.seats().is_empty()
    }

    pub fn holds_seat(&self, user_id: i64, conn: ConnId) -> bool {
        self.seats()
            .get(&user_id)
            .is_some_and(|seat| seat.conn == Connection::Open(conn))
    }

    /// Every seat in the channels `visible` accepts, by user id.
    pub fn members(&self, mut visible: impl FnMut(i64) -> bool) -> Vec<VoiceMember> {
        let mut members: Vec<VoiceMember> = self
            .seats()
            .iter()
            .filter(|(_, seat)| visible(seat.channel_id))
            .map(|(&user_id, seat)| member(user_id, seat))
            .collect();
        members.sort_by_key(|m| m.user_id);
        members
    }

    /// Takes a seat in `channel_id` for `user_id` on connection `conn`.
    ///
    /// With `restore`, it takes back the user's seat in that channel if no
    /// open connection holds it, and refuses to move channels or take a seat
    /// from another open connection unless that connection has the same
    /// `instance`. Without, it moves the user's seat here.
    #[allow(clippy::too_many_arguments)]
    fn take(
        &self,
        user_id: i64,
        conn: ConnId,
        instance: Option<&str>,
        channel_id: i64,
        sources: Vec<VoiceSource>,
        mic_muted: bool,
        sound_muted: bool,
        restore: bool,
    ) -> Result<Taken, TakeError> {
        let mic_muted = mic_muted || !sources.contains(&VoiceSource::Microphone);
        if restore {
            let mut blocks = self.kick_blocks.lock().expect("kick lock");
            blocks.retain(|_, until| *until > Instant::now());
            if blocks.contains_key(&user_id) {
                return Err(TakeError::KickBlocked);
            }
        } else {
            self.kick_blocks.lock().expect("kick lock").remove(&user_id);
        }
        let mut seats = self.seats();
        let mut events = Vec::new();
        let mut restored = false;
        // Check before replacing the caller's own seat, under the same lock.
        let started_call = !restore && !seats.values().any(|seat| seat.channel_id == channel_id);
        match seats.get_mut(&user_id) {
            Some(seat) if restore && seat.channel_id != channel_id => {
                return Err(TakeError::WrongChannel);
            }
            Some(seat)
                if restore
                    && seat.held_elsewhere(conn)
                    && (instance.is_none() || seat.instance.as_deref() != instance) =>
            {
                return Err(TakeError::HeldElsewhere);
            }
            Some(seat) if restore => {
                restored = true;
                seat.conn = Connection::Open(conn);
                seat.instance = instance.map(str::to_string);
                seat.sources = sources.clone();
                self.livekit
                    .enforce(channel_id, user_id, Some(sources.clone()));
                let before = seat.state;
                seat.state.mic_muted = mic_muted;
                seat.state.sound_muted = sound_muted;
                if seat.state != before {
                    events.push((channel_id, Event::VoiceStateUpdated(member(user_id, seat))));
                }
            }
            old => {
                // A rejoin of the same channel keeps the LiveKit identity
                // and so its live tracks.
                let (video, video_at) = match &old {
                    Some(old) if old.channel_id == channel_id => (old.video.clone(), old.video_at),
                    _ => (Video::new(), Instant::now()),
                };
                if let Some(old) = old
                    && old.channel_id != channel_id
                {
                    self.livekit.enforce(old.channel_id, user_id, None);
                    events.push((
                        old.channel_id,
                        Event::VoiceLeft(VoiceLeft {
                            channel_id: old.channel_id,
                            user_id,
                        }),
                    ));
                }
                let mut seat = Seat {
                    channel_id,
                    state: VoiceState {
                        mic_muted,
                        sound_muted,
                        ..Default::default()
                    },
                    sources: sources.clone(),
                    conn: Connection::Open(conn),
                    instance: instance.map(str::to_string),
                    incarnation: self.next_incarnation.fetch_add(1, Ordering::Relaxed),
                    video,
                    video_at,
                    screen_generation: 0,
                    camera_generation: 0,
                    watching: HashSet::new(),
                };
                seat.sync_video();
                events.push((channel_id, Event::VoiceJoined(member(user_id, &seat))));
                seats.insert(user_id, seat);
            }
        }
        let members = seats
            .iter()
            .filter(|(_, s)| s.channel_id == channel_id)
            .map(|(&id, s)| member(id, s))
            .collect();
        Ok(Taken {
            incarnation: seats[&user_id].incarnation,
            started_call,
            sources,
            members,
            restored,
            events,
        })
    }

    /// Removes the user's seat if `keep` accepts it. Returns its channel.
    fn remove_if(&self, user_id: i64, keep: impl FnOnce(&Seat) -> bool) -> Option<i64> {
        let mut seats = self.seats();
        let seat = seats.get(&user_id)?;
        if !keep(seat) {
            return None;
        }
        let channel_id = seats.remove(&user_id)?.channel_id;
        self.livekit.enforce(channel_id, user_id, None);
        Some(channel_id)
    }

    fn block_restore(&self, user_id: i64) {
        self.kick_blocks
            .lock()
            .expect("kick lock")
            .insert(user_id, Instant::now() + KICK_BLOCK);
    }
}

fn member(user_id: i64, seat: &Seat) -> VoiceMember {
    VoiceMember {
        channel_id: seat.channel_id,
        user_id,
        state: seat.state,
    }
}

/// Sends a voice event to the channel's viewers and to `subject`, who hears
/// about their own seat even after losing sight of the channel. The caller
/// holds `AppState::visibility`.
async fn send(state: &AppState, channel_id: i64, subject: i64, event: Event) {
    let viewers = match access::channel_viewers(&state.db.read, channel_id).await {
        Ok(viewers) => viewers.unwrap_or(Viewers::Only(Default::default())),
        Err(e) => {
            crate::error::report("reading voice channel viewers", e);
            Viewers::Only(Default::default())
        }
    };
    state.hub.send_where(
        |user_id| user_id == subject || viewers.contains(user_id),
        event,
    );
}

async fn send_left(state: &AppState, channel_id: i64, user_id: i64) {
    send(
        state,
        channel_id,
        user_id,
        Event::VoiceLeft(VoiceLeft {
            channel_id,
            user_id,
        }),
    )
    .await;
}

/// A displaced client may never send `voice.leave`. Order the departure
/// before any new join, without asking LiveKit to remove the identity again.
async fn displaced(state: &AppState, channel_id: i64, user_id: i64, incarnation: u64) {
    let _lock = state.visibility.write().await;
    {
        let mut seats = state.voice.seats();
        if !seats
            .get(&user_id)
            .is_some_and(|seat| seat.channel_id == channel_id && seat.incarnation == incarnation)
        {
            return;
        }
        seats.remove(&user_id);
    }
    send_left(state, channel_id, user_id).await;
}

/// `voice.join` and `voice.restoreOrJoin`. Checks access with fresh grants;
/// `Ok(None)` means the user may not join this channel. Caller holds visibility.
#[allow(clippy::too_many_arguments)]
pub async fn take_seat(
    state: &AppState,
    user_id: i64,
    conn: ConnId,
    instance: Option<&str>,
    channel_id: i64,
    mic_muted: bool,
    sound_muted: bool,
    restore: bool,
) -> anyhow::Result<Option<Result<Taken, TakeError>>> {
    let pool = &state.db.read;
    let (Some(grants), Some(channel)) = (
        access::user_grants(pool, user_id).await?,
        store::channel(pool, channel_id).await?,
    ) else {
        return Ok(None);
    };
    let overrides = access::channel_overrides(pool, Some(channel_id))
        .await?
        .remove(&channel_id)
        .unwrap_or_default();
    let Some(sources) = allowed_sources(&grants, &channel, &overrides) else {
        return Ok(None);
    };
    let mut taken = match state.voice.take(
        user_id,
        conn,
        instance,
        channel_id,
        sources,
        mic_muted,
        sound_muted,
        restore,
    ) {
        Ok(taken) => taken,
        Err(error) => return Ok(Some(Err(error))),
    };
    for (channel_id, event) in std::mem::take(&mut taken.events) {
        send(state, channel_id, user_id, event).await;
    }
    Ok(Some(Ok(taken)))
}

pub enum Watch {
    Replace(VoiceWatchParams),
    Track(VoiceWatchTrackParams),
}

/// Only explicit changes cue publishers. Dropping a seat or reconnecting
/// already has its own feedback and must not sound like a viewer action.
pub fn watch(state: &AppState, user_id: i64, conn: ConnId, request: Watch) {
    let mut seats = state.voice.seats();
    let Some(viewer) = seats
        .get(&user_id)
        .filter(|s| s.conn == Connection::Open(conn))
    else {
        return;
    };
    let channel_id = viewer.channel_id;
    let mut old = viewer.watching.clone();
    old.retain(|a| {
        seats.get(&a.publisher).is_some_and(|s| {
            if a.generation.is_none() {
                s.incarnation == a.seat
            } else {
                s.audience(a.publisher, a.source, false) == Some(*a)
            }
        })
    });
    let legacy = matches!(request, Watch::Replace(_));
    let audience = |id, source| {
        seats
            .get(&id)
            .filter(|s| id != user_id && s.channel_id == channel_id)?
            .audience(id, source, legacy)
    };
    let next = match request {
        Watch::Replace(p) => p
            .publisher_id
            .and_then(|id| audience(id, p.source))
            .into_iter()
            .collect(),
        Watch::Track(p) => {
            let mut next = old.clone();
            if p.watching {
                next.extend(audience(p.publisher_id, p.source));
            } else {
                next.retain(|a| a.publisher != p.publisher_id || a.source != p.source);
            }
            next
        }
    };
    seats.get_mut(&user_id).unwrap().watching.clone_from(&next);
    drop(seats);
    if matches!(request, Watch::Track(p) if p.automatic) {
        return;
    }
    for (changes, joined) in [
        (old.difference(&next), false),
        (next.difference(&old), true),
    ] {
        for audience in changes {
            state.hub.send_to_user(
                audience.publisher,
                Event::VoiceWatcher(VoiceWatcher { channel_id, joined }),
            );
        }
    }
}

/// `voice.leave`. False when the user has no seat. A seat another open
/// connection holds stays.
pub async fn leave(state: &AppState, user_id: i64, conn: ConnId) -> bool {
    let _lock = state.visibility.read().await;
    let mut had_seat = false;
    let removed = state.voice.remove_if(user_id, |seat| {
        had_seat = true;
        !seat.held_elsewhere(conn)
    });
    if let Some(channel_id) = removed {
        send_left(state, channel_id, user_id).await;
    }
    had_seat
}

/// `voice.updateState`. Only the connection holding the seat can change it.
/// Unmuting needs the microphone source.
pub async fn update_state(
    state: &AppState,
    user_id: i64,
    conn: ConnId,
    mic_muted: Option<bool>,
    sound_muted: Option<bool>,
) -> Option<VoiceState> {
    let _lock = state.visibility.read().await;
    let (event, result) = {
        let mut seats = state.voice.seats();
        let seat = seats
            .get_mut(&user_id)
            .filter(|s| s.conn == Connection::Open(conn))?;
        let before = seat.state;
        if let Some(muted) = mic_muted
            && (muted || seat.sources.contains(&VoiceSource::Microphone))
        {
            seat.state.mic_muted = muted;
        }
        if let Some(muted) = sound_muted {
            seat.state.sound_muted = muted;
        }
        let event = (seat.state != before).then(|| {
            (
                seat.channel_id,
                Event::VoiceStateUpdated(member(user_id, seat)),
            )
        });
        (event, seat.state)
    };
    if let Some((channel_id, event)) = event {
        send(state, channel_id, user_id, event).await;
    }
    Some(result)
}

/// Called when a WebSocket connection ends with `code` (`None` when the
/// client closed it). A kick or ban ends the seat it holds at once, and a
/// kick blocks restores; otherwise the seat waits out [`GRACE`].
pub async fn disconnected(state: &SharedState, conn: ConnId, user_id: i64, code: Option<u16>) {
    let terminal = matches!(code, Some(close::KICKED | close::BANNED));
    if code == Some(close::KICKED) {
        state.voice.block_restore(user_id);
    }
    if terminal {
        let _lock = state.visibility.read().await;
        if let Some(channel_id) = state
            .voice
            .remove_if(user_id, |seat| seat.conn == Connection::Open(conn))
        {
            send_left(state, channel_id, user_id).await;
        }
        return;
    }
    {
        let mut seats = state.voice.seats();
        let Some(seat) = seats
            .get_mut(&user_id)
            .filter(|s| s.conn == Connection::Open(conn))
        else {
            return;
        };
        seat.conn = Connection::Grace(conn);
    }
    tracing::info!("voice seat waiting for a reconnect");
    let state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(GRACE).await;
        let _lock = state.visibility.read().await;
        if let Some(channel_id) = state
            .voice
            .remove_if(user_id, |seat| seat.conn == Connection::Grace(conn))
        {
            tracing::info!(channel_id, "voice seat grace expired");
            send_left(&state, channel_id, user_id).await;
        }
    });
}

/// Ends the user's seat whatever holds it, for moderation. With
/// `block_restore`, as for a kick. Returns whether there was one.
pub async fn evict(state: &AppState, user_id: i64, block_restore: bool) -> bool {
    if block_restore {
        state.voice.block_restore(user_id);
    }
    let _lock = state.visibility.read().await;
    remove_seat(state, user_id).await
}

/// Rotation holds visibility for writing until the old seat is gone.
pub async fn evict_locked(state: &AppState, user_id: i64) {
    if remove_seat(state, user_id).await {
        // An automatic reconnect after changing a password must not reopen the call.
        state.voice.block_restore(user_id);
    }
}

async fn remove_seat(state: &AppState, user_id: i64) -> bool {
    let Some(channel_id) = state.voice.remove_if(user_id, |_| true) else {
        return false;
    };
    send_left(state, channel_id, user_id).await;
    true
}

/// Brings every seat in line with current permissions: removes users who
/// can no longer join their channel, and updates the LiveKit grant of those
/// whose sources changed, which stops a track whose source was revoked.
/// Losing the microphone also mutes the seat. The caller holds visibility
/// for writing through the local decisions and broadcasts, never admin I/O.
pub async fn revalidate(state: &AppState) -> sqlx::Result<()> {
    let seats: Vec<(i64, Seat)> = state
        .voice
        .seats()
        .iter()
        .map(|(&id, seat)| (id, seat.clone()))
        .collect();
    if seats.is_empty() {
        return Ok(());
    }
    let pool = &state.db.read;
    let channels: HashMap<i64, Channel> = store::channels(pool, None)
        .await?
        .into_iter()
        .map(|c| (c.id, c))
        .collect();
    let overrides = access::channel_overrides(pool, None).await?;
    let lk = &state.voice.livekit;
    for (user_id, old) in seats {
        let grants = access::user_grants(pool, user_id).await?;
        let allowed = grants
            .zip(channels.get(&old.channel_id))
            .and_then(|(g, c)| {
                allowed_sources(&g, c, overrides.get(&c.id).map_or(&[], Vec::as_slice))
            });
        let same = |seat: &Seat| seat.incarnation == old.incarnation;
        match allowed {
            None => {
                if let Some(channel_id) = state.voice.remove_if(user_id, same) {
                    tracing::info!(channel_id, "voice access lost; removing");
                    send_left(state, channel_id, user_id).await;
                }
            }
            Some(sources) if sources != old.sources => {
                let muted = {
                    let mut seats = state.voice.seats();
                    let Some(seat) = seats.get_mut(&user_id).filter(|s| same(s)) else {
                        continue;
                    };
                    seat.sources = sources.clone();
                    let mute = !sources.contains(&VoiceSource::Microphone) && !seat.state.mic_muted;
                    seat.state.mic_muted |= mute;
                    lk.enforce(old.channel_id, user_id, Some(sources));
                    mute.then(|| member(user_id, seat))
                };
                tracing::info!(channel_id = old.channel_id, "voice grant changed");
                if let Some(seat) = muted {
                    send(
                        state,
                        seat.channel_id,
                        user_id,
                        Event::VoiceStateUpdated(seat),
                    )
                    .await;
                }
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// After a channel became visible to `user_id`, sends them its voice seats.
pub fn send_channel_members(state: &AppState, user_id: i64, channel_id: i64) {
    for seat in state.voice.members(|id| id == channel_id) {
        state.hub.send_to_user(user_id, Event::VoiceJoined(seat));
    }
}

/// Clears the track flags a restarted SFU no longer has; participants
/// republish and the webhooks set them again.
async fn livekit_restarted(state: &AppState) {
    let _lock = state.visibility.read().await;
    let changed: Vec<VoiceMember> = {
        let mut seats = state.voice.seats();
        seats
            .iter_mut()
            .filter_map(|(&id, seat)| {
                seat.video.clear();
                seat.video_at = Instant::now();
                seat.sync_video().then(|| member(id, seat))
            })
            .collect()
    };
    for seat in changed {
        send(
            state,
            seat.channel_id,
            seat.user_id,
            Event::VoiceStateUpdated(seat),
        )
        .await;
    }
}

/// LiveKit's webhooks: they keep each seat's camera and screen tracks in
/// line with what is published (mutes come from [`poll_video`]), and remove
/// participants that have no seat, such as a kicked user rejoining with an
/// old token.
pub async fn webhook(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: String,
) -> StatusCode {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let Ok(event) = state.voice.livekit.webhooks.receive(&body, auth) else {
        return StatusCode::UNAUTHORIZED;
    };
    let room_name = event
        .room
        .as_ref()
        .map(|r| r.name.clone())
        .unwrap_or_default();
    let Some(participant) = event.participant else {
        return StatusCode::OK;
    };
    if participant.metadata == "cutoff" {
        return StatusCode::OK;
    }
    let (Some(channel_id), Some(user_id)) = (
        parse_id(&room_name, "voice-"),
        parse_id(&participant.identity, "user-"),
    ) else {
        return StatusCode::OK;
    };
    let _lock = state.visibility.read().await;
    let lk = &state.voice.livekit;
    let seat = {
        let seats = state.voice.seats();
        let granted = participant
            .permission
            .as_ref()
            .map(|p| p.can_publish_sources.as_slice())
            .unwrap_or_default();
        if event.event == "participant_joined" {
            lk.joined(channel_id, user_id, granted);
        }
        let Some(seat) = seats.get(&user_id).filter(|s| s.channel_id == channel_id) else {
            if event.event == "participant_joined" {
                tracing::info!(channel_id, "removing a LiveKit participant with no seat");
                lk.enforce(channel_id, user_id, None);
            }
            return StatusCode::OK;
        };
        if event.event == "participant_joined" {
            let wanted: Vec<i32> = seat
                .sources
                .iter()
                .map(|s| livekit::track_source(*s) as i32)
                .collect();
            if granted.len() != wanted.len() || granted.iter().any(|g| !wanted.contains(g)) {
                // A token minted before a permission change.
                lk.enforce(channel_id, user_id, Some(seat.sources.clone()));
            }
            return StatusCode::OK;
        }
        seat.clone()
    };
    let mut video = seat.video.clone();
    match event.event.as_str() {
        "track_published" => {
            if let Some(track) = event.track
                && let Some(source) = video_source(track.source)
            {
                video.insert(track.sid, (source, track.muted));
            }
        }
        "track_unpublished" => {
            if let Some(track) = event.track {
                video.remove(&track.sid);
            }
        }
        "participant_left" => video.clear(),
        _ => {}
    }
    if video != seat.video {
        set_video(&state, user_id, seat.incarnation, None, video).await;
    }
    StatusCode::OK
}

/// Replaces a seat's video tracks and tells its channel if its flags
/// changed. A poll that started at `polled` before a webhook last set them
/// is stale and changes nothing. The caller holds `AppState::visibility`.
async fn set_video(
    state: &AppState,
    user_id: i64,
    incarnation: u64,
    polled: Option<Instant>,
    video: Video,
) {
    let updated = {
        let mut seats = state.voice.seats();
        let Some(seat) = seats
            .get_mut(&user_id)
            .filter(|s| s.incarnation == incarnation)
            .filter(|s| polled.is_none_or(|at| at > s.video_at))
        else {
            return;
        };
        seat.video = video;
        if polled.is_none() {
            seat.video_at = Instant::now();
        }
        seat.sync_video().then(|| member(user_id, seat))
    };
    if let Some(seat) = updated {
        send(
            state,
            seat.channel_id,
            user_id,
            Event::VoiceStateUpdated(seat),
        )
        .await;
    }
}

/// How often [`poll_video`] reads track mute state.
const VIDEO_POLL: Duration = Duration::from_secs(1);

/// Follows mutes of published camera and screen tracks, which LiveKit sends
/// no webhook for: a client may keep its share published for the whole
/// session and mute it between shares. Polls only rooms where a seat has a
/// published camera or screen track.
pub async fn poll_video(state: SharedState, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(VIDEO_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        let mut channels: Vec<i64> = state
            .voice
            .seats()
            .values()
            .filter(|s| !s.video.is_empty())
            .map(|s| s.channel_id)
            .collect();
        channels.sort_unstable();
        channels.dedup();
        for channel_id in channels {
            let polled = Instant::now();
            let Some(participants) = state.voice.livekit.participants(&room(channel_id)).await
            else {
                continue;
            };
            let _lock = state.visibility.read().await;
            for participant in participants {
                let Some(user_id) = parse_id(&participant.identity, "user-") else {
                    continue;
                };
                let seat = state
                    .voice
                    .seats()
                    .get(&user_id)
                    .filter(|s| s.channel_id == channel_id)
                    .map(|s| (s.incarnation, s.video.clone()));
                let video = video_tracks(&participant.tracks);
                if let Some((incarnation, old)) = seat
                    && old != video
                {
                    set_video(&state, user_id, incarnation, Some(polled), video).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChannelPermission::{Join, ShareScreen, Speak, ViewChannel, Webcam};
    use ripcord_protocol::OWNER_ROLE_ID;

    fn channel(private: bool) -> Channel {
        Channel {
            id: 5,
            kind: ChannelKind::Voice,
            name: "v".into(),
            topic: None,
            private,
            position: 0,
            category_id: None,
            voice_bitrate: 96_000,
            voice_dtx: false,
        }
    }

    fn grants(permissions: &[Permission], role_ids: &[i64]) -> MemberGrants {
        MemberGrants {
            user_id: 7,
            role_ids: role_ids.to_vec(),
            banned: false,
            is_owner: role_ids.contains(&OWNER_ROLE_ID),
            permissions: permissions.iter().copied().collect(),
        }
    }

    fn user_override(permissions: &[ChannelPermission]) -> Vec<ChannelOverride> {
        vec![ChannelOverride {
            role_id: None,
            user_id: Some(7),
            permissions: permissions.to_vec(),
        }]
    }

    #[tokio::test]
    async fn restored_connection_gets_its_own_grace_period() -> anyhow::Result<()> {
        let config = crate::config::Config {
            data_dir: std::env::temp_dir().join(format!("rc-grace-{}", uuid::Uuid::now_v7())),
            listen: "127.0.0.1:0".parse()?,
            login_attempts_per_minute: 5,
            idle_timeout: Duration::from_secs(60),
            preview_test_port: None,
            trusted_proxies: vec![],
        };
        std::fs::create_dir(&config.data_dir)?;
        let db = crate::db::Db::open(&config.db_path()).await?;
        crate::seed::seed_if_empty(&db).await?;
        let state = AppState::new(&config, db).await?;
        let take = |conn, restore| {
            state
                .voice
                .take(7, conn, None, 5, vec![], true, false, restore)
                .unwrap_or_else(|_| panic!("connection {conn} could not take the seat"))
        };

        tokio::time::pause();
        assert!(!take(1, false).restored);
        let incarnation = state.voice.seats()[&7].incarnation;
        disconnected(&state, 1, 7, None).await;
        tokio::time::sleep(Duration::from_secs(24)).await;
        assert!(take(2, true).restored);
        assert_eq!(state.voice.seats()[&7].incarnation, incarnation);
        disconnected(&state, 2, 7, None).await;

        // The first timer fired 36 seconds into this outage.
        tokio::time::sleep(GRACE - Duration::from_secs(1)).await;
        assert!(
            !state.voice.is_empty(),
            "first timer evicted the restored seat"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(
            state.voice.is_empty(),
            "second timer did not expire the seat"
        );
        tokio::time::resume();
        state.db.close().await;
        std::fs::remove_dir_all(config.data_dir)?;
        Ok(())
    }

    #[test]
    fn only_unmuted_tracks_count_as_sharing() {
        use livekit_protocol::{TrackInfo, TrackSource};
        let track = |sid: &str, source: TrackSource, muted| TrackInfo {
            sid: sid.into(),
            source: source as i32,
            muted,
            ..Default::default()
        };
        let mut seat = Seat {
            channel_id: 5,
            state: VoiceState::default(),
            sources: vec![],
            conn: Connection::Open(1),
            instance: None,
            incarnation: 1,
            video: Video::new(),
            video_at: Instant::now(),
            screen_generation: 0,
            camera_generation: 0,
            watching: HashSet::new(),
        };
        seat.video = video_tracks(&[
            track("TR_mic", TrackSource::Microphone, false),
            track("TR_cam", TrackSource::Camera, false),
            track("TR_screen", TrackSource::ScreenShare, true),
        ]);
        assert!(seat.sync_video());
        assert!(seat.state.webcam_enabled && !seat.state.sharing_screen);
        let camera = seat.audience(7, VoiceSource::Camera, true).unwrap();
        let tile = seat.audience(7, VoiceSource::Camera, false).unwrap();
        // A second, unmuted share counts even beside the muted one.
        seat.video = video_tracks(&[
            track("TR_screen", TrackSource::ScreenShare, true),
            track("TR_screen2", TrackSource::ScreenShare, false),
        ]);
        assert!(seat.sync_video());
        assert!(!seat.state.webcam_enabled && seat.state.sharing_screen);
        assert!(!seat.sync_video());
        let screen = seat.audience(7, VoiceSource::ScreenShare, false).unwrap();
        seat.video.clear();
        seat.sync_video();
        seat.video = video_tracks(&[
            track("TR_screen2", TrackSource::ScreenShare, false),
            track("TR_cam", TrackSource::Camera, false),
        ]);
        seat.sync_video();
        assert_eq!(seat.audience(7, VoiceSource::Camera, true), Some(camera));
        assert_ne!(seat.audience(7, VoiceSource::Camera, false).unwrap(), tile);
        assert_ne!(
            seat.audience(7, VoiceSource::ScreenShare, false).unwrap(),
            screen
        );
    }

    #[test]
    fn sources_follow_global_and_channel_permissions() {
        use VoiceSource::*;
        let all = [
            Permission::JoinVoiceChannels,
            Permission::ShareScreen,
            Permission::EnableWebcam,
        ];
        let member = grants(&all, &[2]);
        assert_eq!(
            allowed_sources(&member, &channel(false), &[]),
            Some(vec![Microphone, Camera, ScreenShare, ScreenShareAudio])
        );
        // Without the global permissions only the microphone is left.
        let plain = grants(&[Permission::JoinVoiceChannels], &[2]);
        assert_eq!(
            allowed_sources(&plain, &channel(false), &[]),
            Some(vec![Microphone])
        );
        assert_eq!(
            allowed_sources(&grants(&[], &[2]), &channel(false), &[]),
            None
        );
        // A private channel decides each source by its overrides.
        let listen_only = user_override(&[ViewChannel, Join]);
        assert_eq!(
            allowed_sources(&member, &channel(true), &listen_only),
            Some(vec![])
        );
        let share = user_override(&[ViewChannel, Join, ShareScreen, Webcam]);
        assert_eq!(
            allowed_sources(&member, &channel(true), &share),
            Some(vec![Camera, ScreenShare, ScreenShareAudio])
        );
        // JOIN without VIEW_CHANNEL is not enough.
        let blind = user_override(&[Join, Speak]);
        assert_eq!(allowed_sources(&member, &channel(true), &blind), None);
        // Owners get everything; banned users nothing; text channels nothing.
        let owner = grants(&[], &[OWNER_ROLE_ID]);
        assert_eq!(
            allowed_sources(&owner, &channel(true), &user_override(&[])).map(|s| s.len()),
            Some(4)
        );
        let banned = MemberGrants {
            banned: true,
            ..member.clone()
        };
        assert_eq!(allowed_sources(&banned, &channel(false), &[]), None);
        let text = Channel {
            kind: ChannelKind::Text,
            ..channel(false)
        };
        assert_eq!(allowed_sources(&member, &text, &[]), None);
    }
}
