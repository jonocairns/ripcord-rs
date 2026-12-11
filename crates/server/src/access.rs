//! The permission engine and channel visibility, matching
//! `apps/server/src/utils/permission-policy.ts` and the loaders in
//! `db/queries/permissions.ts`.
//!
//! Request checks load fresh grants for each request:
//!
//! - [`require`] and [`require_owner`] for global permissions.
//! - [`has_channel`] and [`require_channel`] for a channel permission. A
//!   public channel grants every channel permission; a private one needs
//!   `VIEW_CHANNEL` and the permission, each decided by the user's override
//!   if they have one and otherwise by any of their roles' overrides that
//!   allows it. Owners pass every check.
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

use std::collections::{HashMap, HashSet};

use ripcord_protocol::{
    Channel, ChannelAccess, ChannelPermission, ChannelPermissionsUpdate, Deleted, Event,
    OWNER_ROLE_ID, Permission,
};
use sqlx::SqlitePool;
use tokio::sync::RwLockWriteGuard;

use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
    store,
};

/// A user's global grants: the union of their roles' permissions.
#[derive(Debug, Clone, Default)]
pub struct UserGrants {
    pub banned: bool,
    pub is_owner: bool,
    /// Raw `role_permissions` strings, including ones no version knows:
    /// granting a role compares its stored strings with these.
    pub permissions: HashSet<String>,
}

impl UserGrants {
    pub fn has(&self, permission: Permission) -> bool {
        self.has_all([permission.as_str()])
    }

    /// True when the user holds every one of `permissions` (and for none).
    /// Banned users hold nothing; Owners hold everything.
    pub fn has_all<'a>(&self, permissions: impl IntoIterator<Item = &'a str>) -> bool {
        if self.banned {
            return false;
        }
        self.is_owner
            || permissions
                .into_iter()
                .all(|p| self.permissions.contains(p))
    }
}

/// One user's override rows on one channel: `(permission, allow)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelGrants {
    pub private: bool,
    pub user: Vec<(String, bool)>,
    pub roles: Vec<(String, bool)>,
}

impl ChannelGrants {
    /// The user's own row decides; otherwise any role row allowing it.
    pub fn resolve(&self, permission: ChannelPermission) -> bool {
        let name = permission.as_str();
        match self.user.iter().find(|(p, _)| p == name) {
            Some((_, allow)) => *allow,
            None => self.roles.iter().any(|(p, allow)| p == name && *allow),
        }
    }
}

/// Request authorization for a channel permission. `None` for a missing user
/// or channel.
#[allow(dead_code)] // TEMP-S1: used by the admin handlers in the next commit.
pub fn has_channel_access(
    user: Option<&UserGrants>,
    channel: Option<&ChannelGrants>,
    permission: ChannelPermission,
) -> bool {
    let Some(channel) = channel else { return false };
    if !channel.private {
        return true;
    }
    let Some(user) = user.filter(|u| !u.banned) else {
        return false;
    };
    user.is_owner
        || (channel.resolve(ChannelPermission::ViewChannel) && channel.resolve(permission))
}

/// Listings and fan-out: can a connected user see the channel.
pub fn can_view_channel(is_owner: bool, channel: &ChannelGrants) -> bool {
    !channel.private || is_owner || channel.resolve(ChannelPermission::ViewChannel)
}

pub async fn user_grants(pool: &SqlitePool, user_id: i64) -> sqlx::Result<Option<UserGrants>> {
    let banned: Option<bool> = sqlx::query_scalar("SELECT banned FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    let Some(banned) = banned else {
        return Ok(None);
    };
    let is_owner = store::role_ids(pool, user_id)
        .await?
        .contains(&OWNER_ROLE_ID);
    let permissions = sqlx::query_scalar(
        "SELECT DISTINCT rp.permission FROM role_permissions rp
         JOIN user_roles ur ON ur.role_id = rp.role_id WHERE ur.user_id = ?",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    Ok(Some(UserGrants {
        banned,
        is_owner,
        permissions,
    }))
}

#[allow(dead_code)] // TEMP-S1: used by the admin handlers in the next commit.
pub async fn channel_grants(
    pool: &SqlitePool,
    user_id: i64,
    channel_id: i64,
) -> sqlx::Result<Option<ChannelGrants>> {
    let private: Option<bool> = sqlx::query_scalar("SELECT private FROM channels WHERE id = ?")
        .bind(channel_id)
        .fetch_optional(pool)
        .await?;
    match private {
        None => return Ok(None),
        Some(false) => return Ok(Some(ChannelGrants::default())),
        Some(true) => {}
    }
    let user = sqlx::query_as(
        "SELECT permission, allow FROM channel_user_permissions WHERE channel_id = ? AND user_id = ?",
    )
    .bind(channel_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let roles = sqlx::query_as(
        "SELECT crp.permission, crp.allow FROM channel_role_permissions crp
         JOIN user_roles ur ON ur.role_id = crp.role_id
         WHERE crp.channel_id = ? AND ur.user_id = ?",
    )
    .bind(channel_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(Some(ChannelGrants {
        private: true,
        user,
        roles,
    }))
}

/// Fails with `forbidden` unless the user holds `permission`.
pub async fn require(
    pool: &SqlitePool,
    user_id: i64,
    permission: Permission,
) -> ApiResult<UserGrants> {
    match user_grants(pool, user_id).await? {
        Some(grants) if grants.has(permission) => Ok(grants),
        _ => Err(ApiError::forbidden(format!(
            "Missing permission {}",
            permission.as_str()
        ))),
    }
}

/// Fails with `forbidden` unless the user is an Owner.
#[allow(dead_code)] // TEMP-S1: used by the admin handlers in the next commit.
pub async fn require_owner(pool: &SqlitePool, user_id: i64) -> ApiResult<UserGrants> {
    match user_grants(pool, user_id).await? {
        Some(grants) if grants.is_owner => Ok(grants),
        _ => Err(ApiError::forbidden(
            "Only server owners can perform this action",
        )),
    }
}

#[allow(dead_code)] // TEMP-S1: used by the admin handlers in the next commit.
pub async fn has_channel(
    pool: &SqlitePool,
    user_id: i64,
    channel_id: i64,
    permission: ChannelPermission,
) -> sqlx::Result<bool> {
    let channel = channel_grants(pool, user_id, channel_id).await?;
    let user = match &channel {
        Some(c) if c.private => user_grants(pool, user_id).await?,
        _ => None,
    };
    Ok(has_channel_access(
        user.as_ref(),
        channel.as_ref(),
        permission,
    ))
}

/// Fails with `forbidden` unless the user holds `permission` in the channel.
/// A missing channel fails the same way, so hidden channels do not show.
#[allow(dead_code)] // TEMP-S1: used by the admin handlers in the next commit.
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

/// The channel's viewers, or `None` if it does not exist.
pub async fn channel_viewers(pool: &SqlitePool, channel_id: i64) -> sqlx::Result<Option<Viewers>> {
    let private: Option<bool> = sqlx::query_scalar("SELECT private FROM channels WHERE id = ?")
        .bind(channel_id)
        .fetch_optional(pool)
        .await?;
    match private {
        None => return Ok(None),
        Some(false) => return Ok(Some(Viewers::Everyone)),
        Some(true) => {}
    }
    let view = ChannelPermission::ViewChannel.as_str();
    let mut viewers: HashSet<i64> =
        sqlx::query_scalar("SELECT user_id FROM user_roles WHERE role_id = ?")
            .bind(OWNER_ROLE_ID)
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect();
    let user_rows: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT user_id, allow FROM channel_user_permissions WHERE channel_id = ? AND permission = ?",
    )
    .bind(channel_id)
    .bind(view)
    .fetch_all(pool)
    .await?;
    let decided: HashSet<i64> = user_rows.iter().map(|(id, _)| *id).collect();
    viewers.extend(
        user_rows
            .iter()
            .filter(|(_, allow)| *allow)
            .map(|(id, _)| id),
    );
    let by_role: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT ur.user_id FROM channel_role_permissions crp
         JOIN user_roles ur ON ur.role_id = crp.role_id
         WHERE crp.channel_id = ? AND crp.permission = ? AND crp.allow = 1",
    )
    .bind(channel_id)
    .bind(view)
    .fetch_all(pool)
    .await?;
    viewers.extend(by_role.into_iter().filter(|id| !decided.contains(id)));
    Ok(Some(Viewers::Only(viewers)))
}

/// Sends an event about a channel to the connected users who can see it, and
/// to no one if the channel no longer exists.
#[allow(dead_code)] // s2 messaging sends its channel events through this.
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
    owners: HashSet<i64>,
    roles_of: HashMap<i64, HashSet<i64>>,
    /// `(channel, user)` to the user's rows.
    user_overrides: HashMap<(i64, i64), Vec<(String, bool)>>,
    /// Channel to `(role, permission, allow)` rows.
    role_overrides: HashMap<i64, Vec<(i64, String, bool)>>,
}

impl Access {
    pub async fn load(pool: &SqlitePool) -> sqlx::Result<Access> {
        let channels = store::channels(pool, None).await?;
        let mut owners = HashSet::new();
        let mut roles_of: HashMap<i64, HashSet<i64>> = HashMap::new();
        for (user_id, role_id) in
            sqlx::query_as::<_, (i64, i64)>("SELECT user_id, role_id FROM user_roles")
                .fetch_all(pool)
                .await?
        {
            if role_id == OWNER_ROLE_ID {
                owners.insert(user_id);
            }
            roles_of.entry(user_id).or_default().insert(role_id);
        }
        let mut user_overrides: HashMap<(i64, i64), Vec<(String, bool)>> = HashMap::new();
        for (channel_id, user_id, permission, allow) in
            sqlx::query_as::<_, (i64, i64, String, bool)>(
                "SELECT channel_id, user_id, permission, allow FROM channel_user_permissions",
            )
            .fetch_all(pool)
            .await?
        {
            user_overrides
                .entry((channel_id, user_id))
                .or_default()
                .push((permission, allow));
        }
        let mut role_overrides: HashMap<i64, Vec<(i64, String, bool)>> = HashMap::new();
        for (channel_id, role_id, permission, allow) in
            sqlx::query_as::<_, (i64, i64, String, bool)>(
                "SELECT channel_id, role_id, permission, allow FROM channel_role_permissions",
            )
            .fetch_all(pool)
            .await?
        {
            role_overrides
                .entry(channel_id)
                .or_default()
                .push((role_id, permission, allow));
        }
        Ok(Access {
            channels,
            owners,
            roles_of,
            user_overrides,
            role_overrides,
        })
    }

    fn grants(&self, user_id: i64, channel: &Channel) -> ChannelGrants {
        if !channel.private {
            return ChannelGrants::default();
        }
        let roles = self.roles_of.get(&user_id);
        ChannelGrants {
            private: true,
            user: self
                .user_overrides
                .get(&(channel.id, user_id))
                .cloned()
                .unwrap_or_default(),
            roles: self
                .role_overrides
                .get(&channel.id)
                .into_iter()
                .flatten()
                .filter(|(role_id, ..)| roles.is_some_and(|r| r.contains(role_id)))
                .map(|(_, permission, allow)| (permission.clone(), *allow))
                .collect(),
        }
    }

    fn can_view(&self, user_id: i64, channel: &Channel) -> bool {
        can_view_channel(
            self.owners.contains(&user_id),
            &self.grants(user_id, channel),
        )
    }

    /// The channels the user can see, ordered by position.
    pub fn visible_channels(&self, user_id: i64) -> Vec<Channel> {
        self.channels
            .iter()
            .filter(|c| self.can_view(user_id, c))
            .cloned()
            .collect()
    }

    /// The user's permissions in each private channel they can see.
    pub fn channel_permissions(&self, user_id: i64) -> Vec<ChannelAccess> {
        let is_owner = self.owners.contains(&user_id);
        self.channels
            .iter()
            .filter(|c| c.private && self.can_view(user_id, c))
            .map(|channel| {
                let grants = self.grants(user_id, channel);
                ChannelAccess {
                    channel_id: channel.id,
                    permissions: ChannelPermission::ALL
                        .into_iter()
                        .filter(|p| is_owner || grants.resolve(*p))
                        .collect(),
                }
            })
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

    /// Sends every connected user what changed in their view.
    pub async fn publish(self) -> sqlx::Result<()> {
        let after = Access::load(&self.state.db.read).await?;
        for user_id in self.state.hub.online_users() {
            for event in self.before.diff(&after, user_id) {
                self.state.hub.send_to_user(user_id, event);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChannelPermission::{Join, ViewChannel};

    fn rows(rows: &[(ChannelPermission, bool)]) -> Vec<(String, bool)> {
        rows.iter()
            .map(|(p, allow)| (p.as_str().to_string(), *allow))
            .collect()
    }

    fn private(
        user: &[(ChannelPermission, bool)],
        roles: &[(ChannelPermission, bool)],
    ) -> ChannelGrants {
        ChannelGrants {
            private: true,
            user: rows(user),
            roles: rows(roles),
        }
    }

    fn member() -> UserGrants {
        UserGrants::default()
    }

    #[test]
    fn global_grants_need_every_permission_and_owners_bypass() {
        let mut user = member();
        user.permissions.insert("UPLOAD_FILES".into());
        assert!(user.has(Permission::UploadFiles));
        assert!(!user.has_all(["UPLOAD_FILES", "JOIN_VOICE_CHANNELS"]));
        assert!(user.has_all([]));
        // A stale string no version knows still counts as held.
        user.permissions.insert("VIEW_CHANNELS".into());
        assert!(user.has_all(["VIEW_CHANNELS"]));
        user.banned = true;
        assert!(!user.has_all([]));
        let owner = UserGrants {
            is_owner: true,
            ..member()
        };
        assert!(owner.has_all(["UPLOAD_FILES", "ANYTHING"]));
    }

    #[test]
    fn channel_access_order_missing_public_view_gate_user_row_owner() {
        let user = member();
        assert!(!has_channel_access(Some(&user), None, Join));
        assert!(has_channel_access(
            Some(&user),
            Some(&ChannelGrants::default()),
            Join
        ));
        // A deleted user still gets public channels.
        assert!(has_channel_access(
            None,
            Some(&ChannelGrants::default()),
            Join
        ));
        assert!(!has_channel_access(
            None,
            Some(&private(&[(ViewChannel, true)], &[])),
            ViewChannel
        ));

        assert!(!has_channel_access(
            Some(&user),
            Some(&private(&[], &[])),
            Join
        ));
        // JOIN alone is not enough without VIEW_CHANNEL.
        assert!(!has_channel_access(
            Some(&user),
            Some(&private(&[(Join, true)], &[])),
            Join
        ));
        let both = private(&[(Join, true), (ViewChannel, true)], &[]);
        assert!(has_channel_access(Some(&user), Some(&both), Join));

        let denied = private(&[(ViewChannel, false), (Join, false)], &[]);
        let owner = UserGrants {
            is_owner: true,
            ..member()
        };
        assert!(has_channel_access(Some(&owner), Some(&denied), Join));
        // Banned users fail private checks, Owners included.
        let banned_owner = UserGrants {
            banned: true,
            ..owner
        };
        assert!(!has_channel_access(
            Some(&banned_owner),
            Some(&denied),
            Join
        ));
        assert!(has_channel_access(
            Some(&banned_owner),
            Some(&ChannelGrants::default()),
            Join
        ));
    }

    #[test]
    fn a_role_allow_beats_a_role_deny_and_a_user_row_beats_both() {
        for roles in [
            [
                (ViewChannel, true),
                (Join, true),
                (ViewChannel, false),
                (Join, false),
            ],
            [
                (ViewChannel, false),
                (Join, false),
                (ViewChannel, true),
                (Join, true),
            ],
        ] {
            let grants = private(&[], &roles);
            assert!(has_channel_access(Some(&member()), Some(&grants), Join));
            let grants = private(&[(Join, false)], &roles);
            assert!(!has_channel_access(Some(&member()), Some(&grants), Join));
            assert!(can_view_channel(false, &grants));
        }
        let user_allows = private(&[(ViewChannel, true)], &[(ViewChannel, false)]);
        assert!(can_view_channel(false, &user_allows));
        let user_denies = private(&[(ViewChannel, false)], &[(ViewChannel, true)]);
        assert!(!can_view_channel(false, &user_denies));
        assert!(can_view_channel(true, &user_denies));
    }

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
