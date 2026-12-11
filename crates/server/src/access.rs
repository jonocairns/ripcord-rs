//! Loading permission data and acting on it: request checks, channel
//! visibility, and event fan-out. The rules themselves live in
//! `ripcord_protocol::MemberGrants`, so clients evaluate the same code the
//! server enforces; they match v2.8's `permission-policy.ts`.
//!
//! Request checks load fresh grants for each request:
//!
//! - [`require`] and [`require_owner`] for global permissions.
//! - [`has_channel`] and [`require_channel`] for a channel permission.
//!
//! Event fan-out uses the same rules without the ban check, since banned
//! users have no connection:
//!
//! - [`send_to_viewers`] sends an event about a channel only to users who can
//!   see it. Messaging uses it for every channel-scoped event.
//! - [`Change`] wraps an admin change that can alter who sees what. It
//!   snapshots visibility before and after and sends each connected user the
//!   difference: `channel.permissions`, then `channel.created`,
//!   `channel.updated`, and `channel.deleted`.
//!
//! Both take `AppState::visibility`, so an event sent to a channel's viewers
//! never interleaves with a change to who those viewers are.

use std::collections::{BTreeMap, HashMap, HashSet};

use ripcord_protocol::{
    Channel, ChannelAccess, ChannelKind, ChannelOverride, ChannelPermission,
    ChannelPermissionsUpdate, Deleted, Event, MemberGrants, OWNER_ROLE_ID, Permission,
};
use sqlx::SqlitePool;
use tokio::sync::RwLockWriteGuard;

use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
    store,
};

/// A user's roles and global permissions, or `None` for a missing user.
/// Stored permission strings no version knows grant nothing and are dropped.
pub async fn user_grants(pool: &SqlitePool, user_id: i64) -> sqlx::Result<Option<MemberGrants>> {
    let banned: Option<bool> = sqlx::query_scalar("SELECT banned FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    let Some(banned) = banned else {
        return Ok(None);
    };
    let role_ids = store::role_ids(pool, user_id).await?;
    let permissions = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT rp.permission FROM role_permissions rp
         JOIN user_roles ur ON ur.role_id = rp.role_id WHERE ur.user_id = ?",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?
    .iter()
    .filter_map(|p| Permission::parse(p))
    .collect();
    Ok(Some(MemberGrants {
        user_id,
        is_owner: role_ids.contains(&OWNER_ROLE_ID),
        role_ids,
        banned,
        permissions,
    }))
}

/// The role and user overrides of every channel, or of one, keyed by
/// channel. An override with only deny rows is kept with no permissions,
/// since a user override decides even when it allows nothing.
pub async fn channel_overrides(
    pool: &SqlitePool,
    only: Option<i64>,
) -> sqlx::Result<HashMap<i64, Vec<ChannelOverride>>> {
    /// Channel, role or user, permission, allow.
    type Row = (i64, Option<i64>, Option<i64>, String, bool);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT channel_id, role_id, NULL, permission, allow FROM channel_role_permissions
           WHERE ?1 IS NULL OR channel_id = ?1
         UNION ALL
         SELECT channel_id, NULL, user_id, permission, allow FROM channel_user_permissions
           WHERE ?1 IS NULL OR channel_id = ?1",
    )
    .bind(only)
    .fetch_all(pool)
    .await?;
    let mut grouped: BTreeMap<(i64, Option<i64>, Option<i64>), Vec<ChannelPermission>> =
        BTreeMap::new();
    for (channel_id, role_id, user_id, permission, allow) in rows {
        let allowed = grouped.entry((channel_id, role_id, user_id)).or_default();
        if let Some(permission) = ChannelPermission::parse(&permission).filter(|_| allow) {
            allowed.push(permission);
        }
    }
    let mut by_channel: HashMap<i64, Vec<ChannelOverride>> = HashMap::new();
    for ((channel_id, role_id, user_id), mut permissions) in grouped {
        permissions.sort_by_key(|p| ChannelPermission::ALL.iter().position(|q| q == p));
        permissions.dedup();
        by_channel
            .entry(channel_id)
            .or_default()
            .push(ChannelOverride {
                role_id,
                user_id,
                permissions,
            });
    }
    Ok(by_channel)
}

/// Whether the channel is private, and its overrides, or `None` if it does
/// not exist.
async fn channel_rules(
    pool: &SqlitePool,
    channel_id: i64,
) -> sqlx::Result<Option<(bool, Vec<ChannelOverride>)>> {
    let private: Option<bool> = sqlx::query_scalar("SELECT private FROM channels WHERE id = ?")
        .bind(channel_id)
        .fetch_optional(pool)
        .await?;
    let Some(private) = private else {
        return Ok(None);
    };
    let overrides = if private {
        channel_overrides(pool, Some(channel_id))
            .await?
            .remove(&channel_id)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(Some((private, overrides)))
}

/// Fails with `forbidden` unless the user holds `permission`.
pub async fn require(
    pool: &SqlitePool,
    user_id: i64,
    permission: Permission,
) -> ApiResult<MemberGrants> {
    match user_grants(pool, user_id).await? {
        Some(grants) if grants.has(permission) => Ok(grants),
        _ => Err(ApiError::forbidden(format!(
            "Missing permission {}",
            permission.as_str()
        ))),
    }
}

/// Fails with `forbidden` unless the user is an Owner. Bans do not matter.
pub async fn require_owner(pool: &SqlitePool, user_id: i64) -> ApiResult<MemberGrants> {
    match user_grants(pool, user_id).await? {
        Some(grants) if grants.is_owner => Ok(grants),
        _ => Err(ApiError::forbidden(
            "Only server owners can perform this action",
        )),
    }
}

/// Whether the user can use `permission` in the channel; false for a
/// missing channel. A missing user still gets public channels.
pub async fn has_channel(
    pool: &SqlitePool,
    user_id: i64,
    channel_id: i64,
    permission: ChannelPermission,
) -> sqlx::Result<bool> {
    let Some((private, overrides)) = channel_rules(pool, channel_id).await? else {
        return Ok(false);
    };
    if !private {
        return Ok(true);
    }
    Ok(user_grants(pool, user_id)
        .await?
        .is_some_and(|grants| grants.has_channel(private, &overrides, permission)))
}

/// Fails with `forbidden` unless the user holds `permission` in the channel.
/// A missing channel fails the same way, so hidden channels do not show.
pub async fn require_channel(
    pool: &SqlitePool,
    user_id: i64,
    channel_id: i64,
    permission: ChannelPermission,
) -> ApiResult<()> {
    if has_channel(pool, user_id, channel_id, permission).await? {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "Missing channel permission {}",
            permission.as_str()
        )))
    }
}

/// Who can see one channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Viewers {
    /// A public channel.
    Everyone,
    Only(HashSet<i64>),
}

impl Viewers {
    pub fn contains(&self, user_id: i64) -> bool {
        match self {
            Viewers::Everyone => true,
            Viewers::Only(ids) => ids.contains(&user_id),
        }
    }
}

async fn roles_of_users(pool: &SqlitePool) -> sqlx::Result<HashMap<i64, Vec<i64>>> {
    let mut roles_of: HashMap<i64, Vec<i64>> = HashMap::new();
    for (user_id, role_id) in
        sqlx::query_as::<_, (i64, i64)>("SELECT user_id, role_id FROM user_roles ORDER BY role_id")
            .fetch_all(pool)
            .await?
    {
        roles_of.entry(user_id).or_default().push(role_id);
    }
    Ok(roles_of)
}

/// The channel's viewers, or `None` if it does not exist.
pub async fn channel_viewers(pool: &SqlitePool, channel_id: i64) -> sqlx::Result<Option<Viewers>> {
    let Some((private, overrides)) = channel_rules(pool, channel_id).await? else {
        return Ok(None);
    };
    if !private {
        return Ok(Some(Viewers::Everyone));
    }
    let viewers = roles_of_users(pool)
        .await?
        .into_iter()
        .filter(|(user_id, role_ids)| {
            MemberGrants::new(*user_id, role_ids, false, &[]).can_view(private, &overrides)
        })
        .map(|(user_id, _)| user_id)
        .collect();
    Ok(Some(Viewers::Only(viewers)))
}

/// Sends an event about a channel to the connected users who can see it, and
/// to no one if the channel no longer exists.
pub async fn send_to_viewers(state: &AppState, channel_id: i64, event: Event) -> sqlx::Result<()> {
    let _lock = state.visibility.read().await;
    if let Some(viewers) = channel_viewers(&state.db.read, channel_id).await? {
        state
            .hub
            .send_where(|user_id| viewers.contains(user_id), event);
    }
    Ok(())
}

/// Every user's view of every channel at one moment.
pub struct Access {
    /// Ordered by position.
    channels: Vec<Channel>,
    roles_of: HashMap<i64, Vec<i64>>,
    overrides: HashMap<i64, Vec<ChannelOverride>>,
}

impl Access {
    pub async fn load(pool: &SqlitePool) -> sqlx::Result<Access> {
        Ok(Access {
            channels: store::channels(pool, None).await?,
            roles_of: roles_of_users(pool).await?,
            overrides: channel_overrides(pool, None).await?,
        })
    }

    fn member(&self, user_id: i64) -> MemberGrants {
        let role_ids = self.roles_of.get(&user_id).map_or(&[][..], Vec::as_slice);
        MemberGrants::new(user_id, role_ids, false, &[])
    }

    fn overrides(&self, channel_id: i64) -> &[ChannelOverride] {
        self.overrides.get(&channel_id).map_or(&[], Vec::as_slice)
    }

    /// The channels the user can see, ordered by position.
    pub fn visible_channels(&self, user_id: i64) -> Vec<Channel> {
        let member = self.member(user_id);
        self.channels
            .iter()
            .filter(|c| member.can_view(c.private, self.overrides(c.id)))
            .cloned()
            .collect()
    }

    /// The user's permissions in each private channel they can see.
    pub fn channel_permissions(&self, user_id: i64) -> Vec<ChannelAccess> {
        let member = self.member(user_id);
        self.channels
            .iter()
            .filter(|c| c.private && member.can_view(true, self.overrides(c.id)))
            .map(|c| member.channel_access(c.id, self.overrides(c.id)))
            .collect()
    }

    /// The events that take `user_id` from this view to `after`.
    fn diff(&self, after: &Access, user_id: i64) -> Vec<Event> {
        let mut events = Vec::new();
        let permissions = after.channel_permissions(user_id);
        if self.channel_permissions(user_id) != permissions {
            events.push(Event::ChannelPermissions(ChannelPermissionsUpdate {
                channels: permissions,
            }));
        }
        let before: HashMap<i64, Channel> = self
            .visible_channels(user_id)
            .into_iter()
            .map(|c| (c.id, c))
            .collect();
        let now = after.visible_channels(user_id);
        for channel in &now {
            match before.get(&channel.id) {
                None => events.push(Event::ChannelCreated(channel.clone())),
                Some(old) if old != channel => events.push(Event::ChannelUpdated(channel.clone())),
                Some(_) => {}
            }
        }
        let now: HashSet<i64> = now.iter().map(|c| c.id).collect();
        let mut gone: Vec<i64> = before.into_keys().filter(|id| !now.contains(id)).collect();
        gone.sort_unstable();
        events.extend(
            gone.into_iter()
                .map(|id| Event::ChannelDeleted(Deleted { id })),
        );
        events
    }
}

/// A change to channels, overrides, or roles. Start it with
/// [`Change::begin`] before reading what the change depends on, make the
/// change, then call [`Change::publish`]. Dropping it without publishing (on
/// an error) sends nothing.
pub struct Change<'a> {
    state: &'a AppState,
    _lock: RwLockWriteGuard<'a, ()>,
    before: Access,
}

impl<'a> Change<'a> {
    pub async fn begin(state: &'a AppState) -> sqlx::Result<Change<'a>> {
        let lock = state.visibility.write().await;
        let before = Access::load(&state.db.read).await?;
        Ok(Change {
            state,
            _lock: lock,
            before,
        })
    }

    /// Sends every connected user what changed in their view, with the read
    /// state of each channel they can newly see.
    /// Sends every connected user what changed in their view, with the
    /// voice seats of voice channels that came into view, then brings voice
    /// seats and their LiveKit grants in line with the change.
    pub async fn publish(self) -> sqlx::Result<()> {
        let after = Access::load(&self.state.db.read).await?;
        for user_id in self.state.hub.online_users() {
            for event in self.before.diff(&after, user_id) {
                // A channel that just became visible brings its unread count.
                let created = match &event {
                    Event::ChannelCreated(channel) => Some(channel.id),
                    _ => None,
                };
                let voice =
                    matches!(&event, Event::ChannelCreated(c) if c.kind == ChannelKind::Voice);
                self.state.hub.send_to_user(user_id, event);
                if let Some(channel_id) = created {
                    let read_state =
                        crate::chat::read_state(&self.state.db.read, user_id, channel_id).await?;
                    self.state
                        .hub
                        .send_to_user(user_id, Event::ChannelReadState(read_state));
                    // And a voice channel brings who is in it.
                    if voice {
                        crate::voice::send_channel_members(self.state, user_id, channel_id);
                    }
                }
            }
        }
        crate::voice::revalidate(self.state).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChannelPermission::ViewChannel;

    /// The request loaders, the bulk snapshot, and the viewer query must agree
    /// on who sees a private channel.
    #[tokio::test]
    async fn loaders_snapshot_and_viewers_agree() {
        let path = std::env::temp_dir().join(format!("rc-access-{}.sqlite", uuid::Uuid::now_v7()));
        let db = crate::db::Db::open(&path).await.unwrap();
        crate::seed::seed_if_empty(&db).await.unwrap();
        let w = &db.write;
        // Users 2 to 6, all Members (role 2); role 3 is extra.
        sqlx::query("INSERT INTO roles (id, name, color, is_persistent, is_default, created_at) VALUES (3, 'Mods', '#fff', 0, 0, 0)")
            .execute(w).await.unwrap();
        for id in 2..=6 {
            sqlx::query("INSERT INTO users (id, identity, password, name, last_login_at, created_at) VALUES (?, ?, 'x', 'u', 0, 0)")
                .bind(id).bind(format!("u{id}")).execute(w).await.unwrap();
            sqlx::query("INSERT INTO user_roles (user_id, role_id, created_at) VALUES (?, 2, 0)")
                .bind(id)
                .execute(w)
                .await
                .unwrap();
        }
        // 2: owner. 3: role 3 allows view. 4: role 3 allows, own row denies.
        // 5: own row allows. 6: nothing.
        for (user, role) in [(2, 1), (3, 3), (4, 3)] {
            sqlx::query("INSERT INTO user_roles (user_id, role_id, created_at) VALUES (?, ?, 0)")
                .bind(user)
                .bind(role)
                .execute(w)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE channels SET private = 1 WHERE id = 1")
            .execute(w)
            .await
            .unwrap();
        for (role, allow) in [(3, true), (2, false)] {
            sqlx::query("INSERT INTO channel_role_permissions (channel_id, role_id, permission, allow, created_at) VALUES (1, ?, 'VIEW_CHANNEL', ?, 0)")
                .bind(role).bind(allow).execute(w).await.unwrap();
        }
        for (user, allow) in [(4, false), (5, true)] {
            sqlx::query("INSERT INTO channel_user_permissions (channel_id, user_id, permission, allow, created_at) VALUES (1, ?, 'VIEW_CHANNEL', ?, 0)")
                .bind(user).bind(allow).execute(w).await.unwrap();
        }

        let pool = &db.read;
        let access = Access::load(pool).await.unwrap();
        let viewers = channel_viewers(pool, 1).await.unwrap().unwrap();
        // User 1 is the seeded Owner.
        assert_eq!(viewers, Viewers::Only(HashSet::from([1, 2, 3, 5])));
        for user in 2..=6 {
            let sees = viewers.contains(user);
            assert_eq!(
                has_channel(pool, user, 1, ViewChannel).await.unwrap(),
                sees,
                "user {user}"
            );
            assert_eq!(
                access.visible_channels(user).iter().any(|c| c.id == 1),
                sees,
                "user {user}"
            );
            assert!(access.visible_channels(user).iter().any(|c| c.id == 2));
        }
        // The owner holds every permission; user 3 holds only VIEW_CHANNEL.
        let owner = access.channel_permissions(2);
        assert_eq!(owner[0].permissions, ChannelPermission::ALL);
        assert_eq!(access.channel_permissions(3)[0].permissions, [ViewChannel]);
        assert!(access.channel_permissions(6).is_empty());
        assert_eq!(
            channel_viewers(pool, 2).await.unwrap(),
            Some(Viewers::Everyone)
        );
        assert_eq!(channel_viewers(pool, 999).await.unwrap(), None);
        assert!(!has_channel(pool, 2, 999, ViewChannel).await.unwrap());

        db.close().await;
        let _ = std::fs::remove_file(&path);
    }
}
