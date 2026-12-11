use std::collections::BTreeMap;

use ripcord_protocol::{
    Category, Channel, Event, Me, Member, OWNER_ROLE_ID, Permission, Ready, Role, ServerInfo,
};

/// What the client knows about the server: the `ready` snapshot with every
/// later event applied in order. Collections are keyed by id.
///
/// A new event is one arm in [`State::apply`]; s2 adds messages per channel as
/// a new field here.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub server: ServerInfo,
    pub me: Me,
    pub roles: BTreeMap<i64, Role>,
    /// Every user, including the caller, with presence.
    pub members: BTreeMap<i64, Member>,
    pub categories: BTreeMap<i64, Category>,
    /// The channels the caller can see; the server sends no others.
    pub channels: BTreeMap<i64, Channel>,
}

fn by_id<T>(items: Vec<T>, id: impl Fn(&T) -> i64) -> BTreeMap<i64, T> {
    items.into_iter().map(|item| (id(&item), item)).collect()
}

impl State {
    pub fn new(ready: Ready) -> State {
        State {
            server: ready.server,
            me: ready.me,
            roles: by_id(ready.roles, |r| r.id),
            members: by_id(ready.members, |m| m.id),
            categories: by_id(ready.categories, |c| c.id),
            channels: by_id(ready.channels, |c| c.id),
        }
    }

    /// Applies one event and returns whether anything changed. Events this
    /// client does not know change nothing.
    pub fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Ready(ready) => *self = State::new(*ready),
            Event::UserCreated(member) | Event::UserUpdated(member) => {
                self.members.insert(member.id, member);
            }
            Event::UserPresence(update) => match self.members.get_mut(&update.user_id) {
                Some(member) => member.status = update.status,
                None => return false,
            },
            Event::ServerUpdated(server) => self.server = server,
            Event::Unknown => return false,
        }
        true
    }

    /// The caller's member entry, which holds their roles and presence.
    pub fn my_member(&self) -> Option<&Member> {
        self.members.get(&self.me.id)
    }

    pub fn is_owner(&self) -> bool {
        self.my_member()
            .is_some_and(|m| m.role_ids.contains(&OWNER_ROLE_ID))
    }

    /// A server-wide permission: held by any of the caller's roles, or by
    /// every Owner.
    pub fn has_permission(&self, permission: Permission) -> bool {
        self.is_owner()
            || self.my_member().is_some_and(|m| {
                m.role_ids
                    .iter()
                    .filter_map(|id| self.roles.get(id))
                    .any(|role| role.permissions.contains(&permission))
            })
    }

    /// Whether the caller has `permission` in a channel they can see.
    ///
    /// Public channels grant what the caller's roles grant. Until s1 sends
    /// the caller's resolved permissions in private channels, only Owners
    /// act in those.
    pub fn has_channel_permission(&self, channel_id: i64, permission: Permission) -> bool {
        let Some(channel) = self.channels.get(&channel_id) else {
            return false;
        };
        self.has_permission(permission) && (!channel.private || self.is_owner())
    }

    /// The channels the caller can see, by position.
    pub fn visible_channels(&self) -> Vec<&Channel> {
        let mut channels: Vec<&Channel> = self.channels.values().collect();
        channels.sort_by_key(|c| (c.position, c.id));
        channels
    }
}

#[cfg(test)]
mod tests {
    use ripcord_protocol::{ChannelKind, PROTOCOL_VERSION, PresenceStatus, PresenceUpdate};

    use super::*;

    const ME: i64 = 7;
    const MEMBER_ROLE: i64 = 2;
    const MODERATOR_ROLE: i64 = 3;

    fn member(id: i64, role_ids: Vec<i64>) -> Member {
        Member {
            id,
            name: format!("user{id}"),
            bio: None,
            banner_color: None,
            role_ids,
            banned: false,
            status: PresenceStatus::Online,
            created_at: 1,
        }
    }

    fn role(id: i64, permissions: Vec<Permission>) -> Role {
        Role {
            id,
            name: format!("role{id}"),
            color: "#fff".into(),
            is_default: false,
            is_persistent: false,
            permissions,
        }
    }

    fn channel(id: i64, private: bool, position: i64) -> Channel {
        Channel {
            id,
            kind: ChannelKind::Text,
            name: format!("channel{id}"),
            topic: None,
            private,
            position,
            category_id: None,
        }
    }

    fn server(name: &str) -> ServerInfo {
        ServerInfo {
            id: "s".into(),
            name: name.into(),
            description: None,
            version: "1".into(),
            has_password: false,
            allow_new_users: true,
        }
    }

    /// The caller holds the Member role; the moderator role is unassigned.
    fn state(my_roles: Vec<i64>) -> State {
        State::new(Ready {
            protocol_version: PROTOCOL_VERSION,
            server: server("before"),
            me: Me {
                id: ME,
                identity: "me".into(),
                must_change_password: false,
                totp_enabled: false,
            },
            roles: vec![
                role(OWNER_ROLE_ID, vec![]),
                role(MEMBER_ROLE, vec![Permission::SendMessages]),
                role(MODERATOR_ROLE, vec![Permission::ManageMessages]),
            ],
            members: vec![member(ME, my_roles), member(8, vec![MEMBER_ROLE])],
            categories: vec![],
            channels: vec![channel(10, false, 2), channel(11, true, 1)],
        })
    }

    #[test]
    fn events_update_members_presence_and_the_server() {
        let mut state = state(vec![MEMBER_ROLE]);

        assert!(state.apply(Event::UserCreated(member(9, vec![MEMBER_ROLE]))));
        assert!(state.apply(Event::UserUpdated(member(8, vec![MODERATOR_ROLE]))));
        assert!(state.apply(Event::UserPresence(PresenceUpdate {
            user_id: 8,
            status: PresenceStatus::Away,
        })));
        assert!(state.apply(Event::ServerUpdated(server("after"))));

        assert_eq!(state.members[&9].name, "user9");
        assert_eq!(state.members[&8].role_ids, [MODERATOR_ROLE]);
        assert_eq!(state.members[&8].status, PresenceStatus::Away);
        assert_eq!(state.server.name, "after");
    }

    #[test]
    fn unknown_events_and_users_change_nothing() {
        let mut state = state(vec![MEMBER_ROLE]);
        let before = state.clone();
        assert!(!state.apply(Event::Unknown));
        assert!(!state.apply(Event::UserPresence(PresenceUpdate {
            user_id: 404,
            status: PresenceStatus::Offline,
        })));
        assert_eq!(state, before);
    }

    #[test]
    fn permissions_come_from_the_callers_roles() {
        let member = state(vec![MEMBER_ROLE]);
        assert!(member.has_permission(Permission::SendMessages));
        assert!(!member.has_permission(Permission::ManageMessages));
        assert!(member.has_channel_permission(10, Permission::SendMessages));
        assert!(!member.has_channel_permission(10, Permission::ManageMessages));
        assert!(!member.has_channel_permission(11, Permission::SendMessages));
        assert!(!member.has_channel_permission(404, Permission::SendMessages));

        let both = state(vec![MEMBER_ROLE, MODERATOR_ROLE]);
        assert!(both.has_channel_permission(10, Permission::ManageMessages));
    }

    #[test]
    fn owners_hold_every_permission_in_every_channel() {
        let owner = state(vec![OWNER_ROLE_ID]);
        for permission in Permission::ALL {
            assert!(owner.has_permission(permission));
            assert!(owner.has_channel_permission(11, permission));
        }
        assert!(!owner.has_channel_permission(404, Permission::SendMessages));
    }
}
