//! Permission evaluation shared by the server, which enforces it, and
//! clients, which use it to show what a user can do. It matches v2.8's
//! `permission-policy.ts`.
//!
//! - Global permissions are the union of a member's roles' permissions,
//!   with no hierarchy and no deny. Members of [`OWNER_ROLE_ID`] hold all
//!   of them, and banned users hold none.
//! - A public channel grants every channel permission and ignores overrides.
//! - A private channel needs `VIEW_CHANNEL` and the requested permission.
//!   Each one is decided by the member's user override if they have one,
//!   otherwise by whether any of their roles' overrides allows it. Owners
//!   pass, and banned users fail.
//!
//! The server evaluates overrides with [`MemberGrants`]. Clients do not
//! receive other users' overrides, so they use [`can_use_channel`] with the
//! `ready` snapshot and the `channel.permissions` events.

use std::collections::HashSet;

use crate::{
    Channel, ChannelAccess, ChannelOverride, ChannelPermission, OWNER_ROLE_ID, Permission, Role,
};

/// What one member holds: their roles and the global permissions those
/// roles carry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberGrants {
    pub user_id: i64,
    pub role_ids: Vec<i64>,
    pub banned: bool,
    pub is_owner: bool,
    pub permissions: HashSet<Permission>,
}

impl MemberGrants {
    /// `roles` may list every role; only those in `role_ids` count.
    pub fn new(user_id: i64, role_ids: &[i64], banned: bool, roles: &[Role]) -> MemberGrants {
        MemberGrants {
            user_id,
            role_ids: role_ids.to_vec(),
            banned,
            is_owner: role_ids.contains(&OWNER_ROLE_ID),
            permissions: roles
                .iter()
                .filter(|role| role_ids.contains(&role.id))
                .flat_map(|role| role.permissions.iter().copied())
                .filter(|p| *p != Permission::Unknown)
                .collect(),
        }
    }

    pub fn has(&self, permission: Permission) -> bool {
        self.has_all([permission])
    }

    /// True when the member holds every one of `permissions`, and for none.
    pub fn has_all(&self, permissions: impl IntoIterator<Item = Permission>) -> bool {
        if self.banned {
            return false;
        }
        self.is_owner
            || permissions
                .into_iter()
                .all(|p| self.permissions.contains(&p))
    }

    /// Resolves one permission from a private channel's overrides: the
    /// member's user override decides; otherwise any of their roles'
    /// overrides allowing it grants it. Ignores ownership and bans.
    pub fn resolve(&self, overrides: &[ChannelOverride], permission: ChannelPermission) -> bool {
        if let Some(own) = overrides.iter().find(|o| o.user_id == Some(self.user_id)) {
            return own.permissions.contains(&permission);
        }
        overrides.iter().any(|o| {
            o.role_id.is_some_and(|id| self.role_ids.contains(&id))
                && o.permissions.contains(&permission)
        })
    }

    /// Request authorization: can the member use `permission` in a channel
    /// with this privacy and these overrides.
    pub fn has_channel(
        &self,
        private: bool,
        overrides: &[ChannelOverride],
        permission: ChannelPermission,
    ) -> bool {
        if !private {
            return true;
        }
        if self.banned {
            return false;
        }
        self.is_owner
            || (self.resolve(overrides, ChannelPermission::ViewChannel)
                && self.resolve(overrides, permission))
    }

    /// Listings and event fan-out: can the member see the channel. Unlike
    /// [`MemberGrants::has_channel`] it skips the ban check, since banned
    /// users have no connection.
    pub fn can_view(&self, private: bool, overrides: &[ChannelOverride]) -> bool {
        !private || self.is_owner || self.resolve(overrides, ChannelPermission::ViewChannel)
    }

    /// The member's permissions in a channel they can view, as sent in
    /// `Ready::channel_permissions`.
    pub fn channel_access(&self, channel_id: i64, overrides: &[ChannelOverride]) -> ChannelAccess {
        ChannelAccess {
            channel_id,
            permissions: ChannelPermission::ALL
                .into_iter()
                .filter(|p| self.is_owner || self.resolve(overrides, *p))
                .collect(),
        }
    }
}

/// For clients: can the signed-in user use `permission` in `channel`.
/// `role_ids` are the user's own (`Member::role_ids` for `Me::id`), and
/// `channel_permissions` is the latest of `Ready::channel_permissions` and
/// the `channel.permissions` event.
pub fn can_use_channel(
    role_ids: &[i64],
    channel: &Channel,
    channel_permissions: &[ChannelAccess],
    permission: ChannelPermission,
) -> bool {
    // DMs require membership, never a role or override.
    if channel.kind.is_direct() {
        return false;
    }
    if role_ids.contains(&OWNER_ROLE_ID) || !channel.private {
        return true;
    }
    channel_permissions
        .iter()
        .find(|access| access.channel_id == channel.id)
        .is_some_and(|access| {
            access.permissions.contains(&ChannelPermission::ViewChannel)
                && access.permissions.contains(&permission)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChannelKind;
    use ChannelPermission::{Join, SendMessages, ViewChannel};

    fn role(id: i64, permissions: &[Permission]) -> Role {
        Role {
            id,
            name: format!("r{id}"),
            color: "#fff".into(),
            is_default: false,
            is_persistent: false,
            permissions: permissions.to_vec(),
        }
    }

    fn user_override(user_id: i64, permissions: &[ChannelPermission]) -> ChannelOverride {
        ChannelOverride {
            role_id: None,
            user_id: Some(user_id),
            permissions: permissions.to_vec(),
        }
    }

    fn role_override(role_id: i64, permissions: &[ChannelPermission]) -> ChannelOverride {
        ChannelOverride {
            role_id: Some(role_id),
            user_id: None,
            permissions: permissions.to_vec(),
        }
    }

    fn member(role_ids: &[i64]) -> MemberGrants {
        MemberGrants::new(7, role_ids, false, &[])
    }

    #[test]
    fn global_grants_are_the_union_of_the_members_roles() {
        let roles = [
            role(2, &[Permission::UploadFiles]),
            role(3, &[Permission::ManageRoles]),
            role(4, &[Permission::ManageUsers]),
        ];
        let grants = MemberGrants::new(7, &[2, 3], false, &roles);
        assert!(grants.has(Permission::UploadFiles) && grants.has(Permission::ManageRoles));
        assert!(!grants.has(Permission::ManageUsers));
        assert!(!grants.has_all([Permission::UploadFiles, Permission::ManageUsers]));
        assert!(grants.has_all([]));
        let banned = MemberGrants::new(7, &[2, 3], true, &roles);
        assert!(!banned.has(Permission::UploadFiles) && !banned.has_all([]));
        // The Owner role grants everything, even with no permission rows.
        let owner = MemberGrants::new(7, &[OWNER_ROLE_ID], false, &[role(OWNER_ROLE_ID, &[])]);
        assert!(owner.has_all(Permission::ALL));
    }

    #[test]
    fn channel_order_public_view_gate_user_override_owner_ban() {
        let user = member(&[2]);
        assert!(user.has_channel(false, &[user_override(7, &[])], Join));
        assert!(!user.has_channel(true, &[], Join));
        // JOIN alone is not enough without VIEW_CHANNEL.
        assert!(!user.has_channel(true, &[user_override(7, &[Join])], Join));
        assert!(user.has_channel(true, &[user_override(7, &[Join, ViewChannel])], Join));
        // Another user's override does nothing for this one.
        assert!(!user.has_channel(true, &[user_override(8, &[Join, ViewChannel])], Join));

        let owner = member(&[OWNER_ROLE_ID]);
        let denied = [user_override(7, &[])];
        assert!(owner.has_channel(true, &denied, Join) && owner.can_view(true, &denied));
        let banned_owner = MemberGrants {
            banned: true,
            ..owner
        };
        assert!(!banned_owner.has_channel(true, &denied, Join));
        assert!(banned_owner.has_channel(false, &denied, Join));
    }

    #[test]
    fn a_role_allow_beats_a_role_deny_and_a_user_override_beats_both() {
        let user = member(&[2, 3]);
        for overrides in [
            vec![
                role_override(2, &[ViewChannel, Join]),
                role_override(3, &[]),
            ],
            vec![
                role_override(3, &[]),
                role_override(2, &[ViewChannel, Join]),
            ],
        ] {
            assert!(user.has_channel(true, &overrides, Join));
            let mut with_user = overrides.clone();
            with_user.push(user_override(7, &[ViewChannel]));
            assert!(!user.has_channel(true, &with_user, Join));
            assert!(user.can_view(true, &with_user));
        }
        // A role the member lacks grants nothing.
        assert!(!member(&[3]).can_view(true, &[role_override(2, &[ViewChannel])]));
        assert!(!user.can_view(
            true,
            &[role_override(2, &[ViewChannel]), user_override(7, &[])]
        ));
        assert_eq!(
            user.channel_access(5, &[role_override(2, &[ViewChannel, SendMessages])]),
            ChannelAccess {
                channel_id: 5,
                permissions: vec![ViewChannel, SendMessages]
            }
        );
    }

    #[test]
    fn clients_resolve_from_their_channel_permissions() {
        let mut channel = Channel {
            id: 5,
            kind: ChannelKind::Text,
            name: "x".into(),
            topic: None,
            private: false,
            position: 0,
            category_id: None,
            voice_bitrate: 96_000,
            voice_dtx: false,
        };
        assert!(can_use_channel(&[2], &channel, &[], Join));
        channel.private = true;
        assert!(!can_use_channel(&[2], &channel, &[], Join));
        assert!(can_use_channel(&[2, OWNER_ROLE_ID], &channel, &[], Join));
        let access = [ChannelAccess {
            channel_id: 5,
            permissions: vec![ViewChannel, SendMessages],
        }];
        assert!(can_use_channel(&[2], &channel, &access, SendMessages));
        assert!(!can_use_channel(&[2], &channel, &access, Join));
        channel.kind = ChannelKind::Direct;
        assert!(!can_use_channel(
            &[OWNER_ROLE_ID],
            &channel,
            &access,
            SendMessages
        ));
    }
}
