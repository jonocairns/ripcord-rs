use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use ripcord_protocol::{
    Category, Channel, ChannelAccess, ChannelKind, ChannelPermission, DirectSummary, Emoji, Event,
    Me, Member, MemberGrants, Message, OWNER_ROLE_ID, Permission, ReadState, Ready, Role,
    ServerInfo, UnreadPreview, VoiceMember, can_use_channel,
};

/// What the client knows about the server: the `ready` snapshot with every
/// later event applied in order. Collections are keyed by id.
///
/// A new event is one arm in [`State::apply`]. Message history is not kept
/// here: fetch it with `messages.list` and apply the `message.*` events to it.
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
    /// False on older servers, even though the inbox is also empty there.
    pub supports_directs: bool,
    /// Conversations the caller belongs to. Never listed in `channels`.
    pub directs: BTreeMap<i64, DirectSummary>,
    /// The caller's outgoing blocks. Incoming blocks are not disclosed.
    pub blocked_user_ids: BTreeSet<i64>,
    /// The caller's permissions in each private channel they can see. Public
    /// channels grant every channel permission, so they are not listed.
    pub channel_permissions: Vec<ChannelAccess>,
    /// The server's custom emoji.
    pub emojis: BTreeMap<i64, Emoji>,
    /// The caller's read state by channel. `message.created` from another
    /// member counts one more unread; `channel.readState` replaces an entry.
    pub read_states: BTreeMap<i64, ReadState>,
    /// Voice seats in the channels the caller can see, keyed by user id. A
    /// user holds at most one seat.
    pub voice: BTreeMap<i64, VoiceMember>,
}

fn by_id<T>(items: Vec<T>, id: impl Fn(&T) -> i64) -> BTreeMap<i64, T> {
    items.into_iter().map(|item| (id(&item), item)).collect()
}

impl State {
    pub fn new(mut ready: Ready) -> State {
        let supports_directs = ready.directs.is_some();
        let mut directs = by_id(ready.directs.unwrap_or_default(), |d| d.id);
        directs.retain(|_, d| d.kind.is_direct() && d.member_ids.contains(&ready.me.id));
        ready.channels.retain(|c| !c.kind.is_direct());
        ready.voice.retain(|v| v.channel_id >= 0);
        ready
            .read_states
            .retain(|r| r.channel_id >= 0 || directs.contains_key(&r.channel_id));
        State {
            server: ready.server,
            me: ready.me,
            roles: by_id(ready.roles, |r| r.id),
            members: by_id(ready.members, |m| m.id),
            categories: by_id(ready.categories, |c| c.id),
            channels: by_id(ready.channels, |c| c.id),
            supports_directs,
            directs,
            blocked_user_ids: ready.blocked_user_ids.into_iter().collect(),
            channel_permissions: ready.channel_permissions,
            emojis: by_id(ready.emojis, |e| e.id),
            read_states: by_id(ready.read_states, |r| r.channel_id),
            voice: by_id(ready.voice, |v| v.user_id),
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
            Event::UserDeleted(deleted) => {
                self.voice.remove(&deleted.id);
                self.blocked_user_ids.remove(&deleted.id);
                // Server-channel posts cascade with the account, without
                // individual message.deleted events.
                for read in self.read_states.values_mut() {
                    if read
                        .preview
                        .as_ref()
                        .is_some_and(|p| p.user_id == deleted.id)
                    {
                        read.preview = None;
                    }
                }
                self.directs.retain(|id, direct| {
                    if !direct.member_ids.contains(&deleted.id) {
                        return true;
                    }
                    if direct.kind == ChannelKind::Direct || deleted.id == self.me.id {
                        self.read_states.remove(id);
                        return false;
                    }
                    direct.member_ids.retain(|user| *user != deleted.id);
                    true
                });
                return self.members.remove(&deleted.id).is_some();
            }
            Event::ServerUpdated(server) => self.server = server,
            Event::RoleCreated(role) | Event::RoleUpdated(role) => {
                self.roles.insert(role.id, role);
            }
            Event::RoleDeleted(deleted) => return self.roles.remove(&deleted.id).is_some(),
            Event::CategoryCreated(category) | Event::CategoryUpdated(category) => {
                self.categories.insert(category.id, category);
            }
            Event::CategoryDeleted(deleted) => {
                return self.categories.remove(&deleted.id).is_some();
            }
            // `channel.created` means the caller can see the channel now, so
            // it is an upsert like `channel.updated`.
            Event::ChannelCreated(channel) | Event::ChannelUpdated(channel) => {
                if channel.kind.is_direct() {
                    return false;
                }
                self.channels.insert(channel.id, channel);
            }
            Event::ChannelDeleted(deleted) => {
                self.channel_permissions
                    .retain(|access| access.channel_id != deleted.id);
                self.read_states.remove(&deleted.id);
                self.voice.retain(|_, seat| seat.channel_id != deleted.id);
                return self.channels.remove(&deleted.id).is_some();
            }
            Event::ChannelPermissions(update) => self.channel_permissions = update.channels,
            Event::DirectUpdated(direct) => {
                if !self.supports_directs || !direct.kind.is_direct() {
                    return false;
                }
                if !direct.member_ids.contains(&self.me.id) {
                    return self.remove_direct(direct.id);
                }
                self.directs.insert(direct.id, direct);
            }
            Event::DirectRemoved(deleted) => return self.remove_direct(deleted.id),
            Event::DirectBlockChanged(change) => {
                return if change.blocked {
                    self.blocked_user_ids.insert(change.user_id)
                } else {
                    self.blocked_user_ids.remove(&change.user_id)
                };
            }
            Event::ChannelReadState(read_state) => {
                let id = read_state.channel_id;
                if id >= 0 && !self.channels.contains_key(&id) {
                    return false;
                }
                if id < 0
                    && (!self.directs.contains_key(&id)
                        || self.direct_cursor(id) > read_state.last_read_message_id)
                {
                    return false;
                }
                self.read_states.insert(id, read_state);
            }
            Event::MessageCreated(message) => {
                // Our own sends bump the inbox too, but never mark unseen
                // messages read. Only a caller-scoped read event does that.
                let mut bumped = false;
                if let Some(direct) = self.directs.get_mut(&message.channel_id)
                    && direct.last_message_at < Some(message.created_at)
                {
                    direct.last_message_at = Some(message.created_at);
                    bumped = true;
                }
                if !self.is_unread_message(&message) {
                    return bumped;
                }
                let read_state = self
                    .read_states
                    .entry(message.channel_id)
                    .or_insert(ReadState {
                        channel_id: message.channel_id,
                        last_read_message_id: None,
                        unread_count: 0,
                        preview: None,
                    });
                read_state.unread_count += 1;
                if self
                    .channels
                    .get(&message.channel_id)
                    .is_some_and(|c| c.kind == ChannelKind::Text)
                    && read_state
                        .preview
                        .as_ref()
                        .is_none_or(|p| message.id > p.message_id)
                {
                    read_state.preview = Some(UnreadPreview::new(
                        message.id,
                        message.user_id,
                        &message.content,
                    ));
                }
            }
            Event::MessageUpdated(message) => {
                let Some(preview) = self
                    .read_states
                    .get_mut(&message.channel_id)
                    .and_then(|r| r.preview.as_mut())
                    .filter(|p| p.message_id == message.id)
                else {
                    return false;
                };
                let updated = UnreadPreview::new(message.id, message.user_id, &message.content);
                if *preview == updated {
                    return false;
                }
                *preview = updated;
            }
            Event::MessageDeleted(deleted) => {
                let Some(read) = self.read_states.get_mut(&deleted.channel_id) else {
                    return false;
                };
                if read
                    .preview
                    .as_ref()
                    .is_none_or(|p| p.message_id != deleted.id)
                {
                    return false;
                }
                read.preview = None;
                read.unread_count -= 1;
            }
            Event::EmojiCreated(emoji) | Event::EmojiUpdated(emoji) => {
                self.emojis.insert(emoji.id, emoji);
            }
            Event::EmojiDeleted(deleted) => return self.emojis.remove(&deleted.id).is_some(),
            // Message history and attachment links live outside `State`.
            Event::MessageTyping(_)
            | Event::DirectHistoryChanged(_)
            | Event::ChannelFileAccess(_)
            | Event::VoiceWatcher(_)
            | Event::Unknown => return false,
            Event::VoiceJoined(seat) | Event::VoiceStateUpdated(seat) => {
                if seat.channel_id < 0 {
                    return false;
                }
                self.voice.insert(seat.user_id, seat);
            }
            Event::VoiceLeft(left) => {
                let seated = self
                    .voice
                    .get(&left.user_id)
                    .is_some_and(|seat| seat.channel_id == left.channel_id);
                if !seated {
                    return false;
                }
                self.voice.remove(&left.user_id);
            }
        }
        true
    }

    fn remove_direct(&mut self, id: i64) -> bool {
        if self.directs.remove(&id).is_none() {
            return false;
        }
        self.read_states.remove(&id);
        true
    }

    fn direct_cursor(&self, id: i64) -> Option<i64> {
        self.read_states
            .get(&id)
            .and_then(|r| r.last_read_message_id)
    }

    pub(crate) fn is_unread_message(&self, message: &Message) -> bool {
        if message.user_id == self.me.id {
            return false;
        }
        let id = message.channel_id;
        if id < 0 {
            return self.directs.contains_key(&id) && self.direct_cursor(id) < Some(message.id);
        }
        self.channels.contains_key(&id)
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
    /// every Owner. Evaluated by the same code the server enforces.
    pub fn has_permission(&self, permission: Permission) -> bool {
        self.my_member().is_some_and(|m| {
            let roles: Vec<Role> = self.roles.values().cloned().collect();
            MemberGrants::new(m.id, &m.role_ids, m.banned, &roles).has(permission)
        })
    }

    /// Picker eligibility and one-to-one sends. Only the server can check a
    /// block in the opposite direction. Existing groups ignore pair blocks.
    pub fn can_send_direct(&self, peer_id: i64) -> bool {
        self.supports_directs
            && self.available_peer(peer_id)
            && self.has_permission(Permission::SendMessages)
    }

    fn available_peer(&self, peer_id: i64) -> bool {
        peer_id != self.me.id
            && !self.blocked_user_ids.contains(&peer_id)
            && self.members.get(&peer_id).is_some_and(|peer| !peer.banned)
    }

    /// A pair block prevents contact, but not withdrawing an existing reaction.
    pub fn can_retract_pair_reaction(&self, channel_id: i64) -> bool {
        self.directs.get(&channel_id).is_some_and(|direct| {
            direct.kind == ChannelKind::Direct
                && direct.member_ids.iter().any(|&id| {
                    id != self.me.id && self.members.get(&id).is_some_and(|peer| !peer.banned)
                })
                && self.has_permission(Permission::ReactToMessages)
        })
    }

    /// Whether the caller has `permission` in a channel they can see: the
    /// global permission, and in a private channel also the matching channel
    /// permission from `channel_permissions`, as the server checks. Sending
    /// pairs with SEND_MESSAGES, joining voice with JOIN, screen sharing with
    /// SHARE_SCREEN, the webcam with WEBCAM, and everything else with
    /// VIEW_CHANNEL. In DMs only chat permissions apply, even for Owners.
    pub fn has_channel_permission(&self, channel_id: i64, permission: Permission) -> bool {
        if let Some(direct) = self.directs.get(&channel_id) {
            return matches!(
                permission,
                Permission::SendMessages | Permission::ReactToMessages
            ) && direct.member_ids.len() > 1
                && (direct.kind == ChannelKind::GroupDirect
                    || direct
                        .member_ids
                        .iter()
                        .any(|&peer| self.available_peer(peer)))
                && self.has_permission(permission);
        }
        let (Some(channel), Some(me)) = (self.channels.get(&channel_id), self.my_member()) else {
            return false;
        };
        let channel_permission = match permission {
            Permission::SendMessages => ChannelPermission::SendMessages,
            Permission::JoinVoiceChannels => ChannelPermission::Join,
            Permission::ShareScreen => ChannelPermission::ShareScreen,
            Permission::EnableWebcam => ChannelPermission::Webcam,
            _ => ChannelPermission::ViewChannel,
        };
        self.has_permission(permission)
            && can_use_channel(
                &me.role_ids,
                channel,
                &self.channel_permissions,
                channel_permission,
            )
    }

    /// The caller's voice seat.
    pub fn my_voice(&self) -> Option<&VoiceMember> {
        self.voice.get(&self.me.id)
    }

    /// The members of one voice channel, by user id.
    pub fn voice_members(&self, channel_id: i64) -> Vec<&VoiceMember> {
        self.voice
            .values()
            .filter(|seat| seat.channel_id == channel_id)
            .collect()
    }

    /// The channels the caller can see, by position.
    pub fn visible_channels(&self) -> Vec<&Channel> {
        let mut channels: Vec<&Channel> = self.channels.values().collect();
        channels.sort_by_key(|c| (c.position, c.id));
        channels
    }

    /// Inbox order, newest first. An empty group starts at creation time.
    pub fn visible_directs(&self) -> Vec<&DirectSummary> {
        let mut directs: Vec<_> = self.directs.values().collect();
        directs.sort_by_key(|d| Reverse((d.last_message_at.unwrap_or(d.created_at), d.id)));
        directs
    }
}

#[cfg(test)]
mod tests {
    use ripcord_protocol::{
        ChannelPermissionsUpdate, Deleted, PROTOCOL_VERSION, PresenceStatus, PresenceUpdate,
    };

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
            avatar: None,
            banner: None,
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
            voice_bitrate: 96_000,
            voice_dtx: false,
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
            logo: None,
            separate_registration: true,
            registration_name: true,
        }
    }

    fn ready(my_roles: Vec<i64>) -> Ready {
        Ready {
            protocol_version: PROTOCOL_VERSION,
            server: server("before"),
            me: Me {
                id: ME,
                identity: "me".into(),
                must_change_password: false,
                reset_notices: vec![],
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
            directs: Some(vec![]),
            blocked_user_ids: vec![],
            channel_permissions: vec![],
            emojis: vec![],
            read_states: vec![],
            voice: vec![],
        }
    }

    fn state(my_roles: Vec<i64>) -> State {
        State::new(ready(my_roles))
    }

    fn direct(id: i64, kind: ChannelKind) -> DirectSummary {
        DirectSummary {
            id,
            kind,
            name: None,
            member_ids: vec![ME, 8],
            last_message_at: None,
            created_at: 1,
        }
    }

    fn message(user_id: i64, channel_id: i64, id: i64, created_at: i64) -> Event {
        Event::MessageCreated(Message {
            id,
            channel_id,
            user_id,
            content: "hi".into(),
            editable: true,
            created_at,
            updated_at: None,
            files: vec![],
            reactions: vec![],
            preview: None,
        })
    }

    #[test]
    fn ready_replaces_the_inbox_and_advertises_support_even_without_channels() {
        let mut snapshot = ready(vec![MEMBER_ROLE]);
        snapshot.channels.clear();
        snapshot.directs = Some(vec![direct(-3, ChannelKind::Direct)]);
        snapshot.read_states.push(ReadState {
            channel_id: -3,
            last_read_message_id: Some(-6),
            unread_count: 2,
            preview: None,
        });
        let mut state = State::new(snapshot.clone());
        assert_eq!(state.read_states[&-3].unread_count, 2);
        assert_eq!(state.visible_directs()[0].id, -3);
        assert!(state.visible_channels().is_empty());
        assert!(state.can_send_direct(8));

        snapshot.directs = Some(vec![]);
        state.apply(Event::Ready(Box::new(snapshot.clone())));
        assert!(state.supports_directs && state.directs.is_empty());
        assert!(state.read_states.is_empty());
        snapshot.directs = None;
        state.apply(Event::Ready(Box::new(snapshot)));
        assert!(!state.supports_directs);
        assert!(!state.can_send_direct(8));
    }

    #[test]
    fn direct_messages_bump_the_inbox_and_only_unseen_peer_messages_count() {
        let mut state = state(vec![MEMBER_ROLE]);
        state.apply(Event::DirectUpdated(direct(-3, ChannelKind::Direct)));
        state.apply(Event::DirectUpdated(direct(-2, ChannelKind::GroupDirect)));
        assert_eq!(state.visible_directs()[0].id, -2);
        assert!(state.apply(message(8, -3, i64::MIN, 2)));
        assert_eq!(state.visible_directs()[0].id, -3);
        assert_eq!(state.read_states[&-3].unread_count, 1);
        assert!(state.apply(message(ME, -2, -5, 3)));
        assert_eq!(state.visible_directs()[0].id, -2);
        assert!(!state.read_states.contains_key(&-2));
        assert!(state.apply(message(ME, -3, -4, 4)));
        assert_eq!(state.read_states[&-3].unread_count, 1);

        let seen = ReadState {
            channel_id: -3,
            last_read_message_id: Some(-3),
            unread_count: 0,
            preview: None,
        };
        assert!(state.apply(Event::ChannelReadState(seen.clone())));
        assert!(!state.apply(Event::ChannelReadState(ReadState {
            last_read_message_id: Some(-4),
            unread_count: 1,
            ..seen.clone()
        })));
        let late = message(8, -3, -3, 3);
        assert_eq!(state.sound(&late), None);
        assert!(!state.apply(late));
        assert_eq!(state.directs[&-3].last_message_at, Some(4));
        assert_eq!(state.read_states[&-3], seen);
        assert!(state.apply(message(8, -3, -1, 5)));
        assert_eq!(state.read_states[&-3].unread_count, 1);
    }

    #[test]
    fn losing_membership_drops_reads_and_late_events_without_touching_voice() {
        let mut state = state(vec![OWNER_ROLE_ID]);
        let seat = VoiceMember {
            channel_id: 10,
            user_id: ME,
            state: Default::default(),
        };
        state.apply(Event::VoiceJoined(seat));
        let mut group = direct(-1, ChannelKind::GroupDirect);
        state.apply(Event::DirectUpdated(group.clone()));
        state.apply(message(8, -1, -2, 2));
        group.name = Some("later".into());
        group.last_message_at = Some(2);
        state.apply(Event::DirectUpdated(group.clone()));
        assert_eq!(state.directs[&-1].name.as_deref(), Some("later"));
        let read = state.read_states[&-1].clone();
        assert_eq!(read.unread_count, 1);
        assert!(!state.apply(Event::VoiceJoined(VoiceMember {
            channel_id: -1,
            ..seat
        })));
        assert!(state.apply(Event::DirectRemoved(Deleted { id: -1 })));
        assert!(!state.has_channel_permission(-1, Permission::SendMessages));
        assert!(!state.apply(Event::ChannelReadState(read)));
        let late = message(8, -1, -1, 3);
        assert_eq!(state.sound(&late), None);
        assert!(!state.apply(late));
        group.member_ids = vec![8];
        assert!(!state.apply(Event::DirectUpdated(group)));
        assert!(state.directs.is_empty() && state.read_states.is_empty());
        assert_eq!(state.my_voice(), Some(&seat));
    }

    #[test]
    fn outgoing_blocks_sync_across_devices_and_only_restrict_new_picks_and_pairs() {
        use ripcord_protocol::methods::SetDirectBlockParams;
        let mut snapshot = ready(vec![OWNER_ROLE_ID]);
        snapshot.blocked_user_ids = vec![8];
        snapshot.directs = Some(vec![
            direct(-2, ChannelKind::Direct),
            direct(-1, ChannelKind::GroupDirect),
        ]);
        let mut state = State::new(snapshot);
        let change = |blocked| {
            Event::DirectBlockChanged(SetDirectBlockParams {
                user_id: 8,
                blocked,
            })
        };
        assert!(state.blocked_user_ids.contains(&8));
        assert!(!state.can_send_direct(8));
        assert!(!state.has_channel_permission(-2, Permission::SendMessages));
        assert!(!state.has_channel_permission(-2, Permission::ReactToMessages));
        assert!(state.can_retract_pair_reaction(-2));
        assert!(!state.can_retract_pair_reaction(-1));
        assert!(state.apply(change(false)));
        assert!(state.can_send_direct(8));
        assert!(state.has_channel_permission(-2, Permission::SendMessages));
        assert!(state.apply(change(true)));
        assert!(!state.apply(change(true)));
        assert!(!state.has_channel_permission(-2, Permission::SendMessages));
        assert!(state.has_channel_permission(-1, Permission::SendMessages));
        assert!(state.apply(message(8, -1, -1, 2)));
        assert_eq!(state.read_states[&-1].unread_count, 1);
        state.apply(Event::UserDeleted(Deleted { id: 8 }));
        assert!(state.blocked_user_ids.is_empty());
    }

    #[test]
    fn dm_chat_permissions_follow_roles_and_peer_eligibility_but_never_moderation() {
        let mut state = state(vec![MODERATOR_ROLE]);
        state.apply(Event::DirectUpdated(direct(-2, ChannelKind::Direct)));
        state.apply(Event::DirectUpdated(direct(-1, ChannelKind::GroupDirect)));
        assert!(!state.has_channel_permission(-2, Permission::ManageMessages));
        assert!(!state.has_channel_permission(-2, Permission::SendMessages));
        assert!(!state.has_channel_permission(-1, Permission::ReactToMessages));
        assert!(!state.can_retract_pair_reaction(-2));
        state.apply(Event::UserUpdated(member(ME, vec![OWNER_ROLE_ID])));
        assert!(!state.can_send_direct(ME));
        assert!(!state.can_send_direct(404));
        for id in [-1, -2] {
            assert!(state.has_channel_permission(id, Permission::SendMessages));
            assert!(state.has_channel_permission(id, Permission::ReactToMessages));
            assert!(!state.has_channel_permission(id, Permission::UploadFiles));
            assert!(!state.has_channel_permission(id, Permission::ManageMessages));
            assert!(!state.has_channel_permission(id, Permission::ManageChannels));
            assert!(!state.has_channel_permission(id, Permission::JoinVoiceChannels));
        }
        state.apply(Event::UserUpdated(Member {
            banned: true,
            ..member(8, vec![])
        }));
        assert!(!state.has_channel_permission(-2, Permission::SendMessages));
        assert!(!state.can_retract_pair_reaction(-2));
        assert!(state.has_channel_permission(-1, Permission::SendMessages));
        state.apply(Event::UserDeleted(Deleted { id: 8 }));
        assert!(!state.directs.contains_key(&-2));
        assert_eq!(state.directs[&-1].member_ids, [ME]);
        assert_eq!(state.directs[&-1].kind, ChannelKind::GroupDirect);
        assert!(!state.has_channel_permission(-1, Permission::SendMessages));
    }

    #[test]
    fn others_messages_count_as_unread_until_a_read_state_arrives() {
        let mut state = state(vec![MEMBER_ROLE]);
        assert!(state.apply(message(8, 10, 1, 1)));
        assert!(state.apply(message(8, 10, 2, 2)));
        assert!(!state.apply(message(ME, 10, 3, 3)));
        assert!(!state.apply(message(8, 404, 4, 4)));
        assert_eq!(state.read_states[&10].unread_count, 2);
        let Event::MessageCreated(mut edit) = message(8, 10, 2, 2) else {
            unreachable!()
        };
        edit.content = "🦉".repeat(121);
        assert!(state.apply(Event::MessageUpdated(edit)));
        assert_eq!(
            state.read_states[&10].preview.as_ref().unwrap().content,
            "🦉".repeat(120)
        );
        assert!(
            state.apply(Event::MessageDeleted(ripcord_protocol::MessageDeleted {
                id: 2,
                channel_id: 10
            }))
        );
        assert!(state.read_states[&10].preview.is_none());
        assert_eq!(state.read_states[&10].unread_count, 1);
        assert!(state.apply(Event::ChannelReadState(ReadState {
            channel_id: 10,
            last_read_message_id: Some(3),
            unread_count: 0,
            preview: None,
        })));
        assert_eq!(state.read_states[&10].unread_count, 0);
        assert!(state.apply(Event::ChannelDeleted(Deleted { id: 10 })));
        assert!(!state.read_states.contains_key(&10));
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
    fn private_channels_need_the_matching_channel_permission() {
        let mut state = state(vec![MEMBER_ROLE, MODERATOR_ROLE]);
        assert!(
            state.apply(Event::ChannelPermissions(ChannelPermissionsUpdate {
                channels: vec![ChannelAccess {
                    channel_id: 11,
                    permissions: vec![ChannelPermission::ViewChannel],
                }],
            }))
        );
        // MANAGE_MESSAGES pairs with VIEW_CHANNEL; sending needs SEND_MESSAGES.
        assert!(state.has_channel_permission(11, Permission::ManageMessages));
        assert!(!state.has_channel_permission(11, Permission::SendMessages));

        state.apply(Event::ChannelPermissions(ChannelPermissionsUpdate {
            channels: vec![ChannelAccess {
                channel_id: 11,
                permissions: vec![
                    ChannelPermission::ViewChannel,
                    ChannelPermission::SendMessages,
                ],
            }],
        }));
        assert!(state.has_channel_permission(11, Permission::SendMessages));
        // The global permission is still needed.
        assert!(!state.has_channel_permission(11, Permission::UploadFiles));

        assert!(state.apply(Event::ChannelDeleted(Deleted { id: 11 })));
        assert!(!state.channels.contains_key(&11) && state.channel_permissions.is_empty());
        assert!(!state.has_channel_permission(11, Permission::SendMessages));
    }

    #[test]
    fn admin_events_update_roles_categories_channels_and_members() {
        let mut state = state(vec![MEMBER_ROLE]);
        let category = Category {
            id: 4,
            name: "c".into(),
            position: 1,
        };
        assert!(state.apply(Event::CategoryCreated(category.clone())));
        assert!(state.apply(Event::RoleCreated(role(5, vec![]))));
        let mut renamed = channel(10, false, 2);
        renamed.name = "renamed".into();
        assert!(state.apply(Event::ChannelUpdated(renamed)));
        // A repeated create is an upsert.
        assert!(state.apply(Event::ChannelCreated(channel(12, false, 3))));
        assert!(state.apply(Event::ChannelCreated(channel(12, false, 4))));
        assert_eq!(state.categories[&4], category);
        assert_eq!(state.channels[&10].name, "renamed");
        assert_eq!(state.channels[&12].position, 4);

        assert!(state.apply(Event::RoleDeleted(Deleted { id: 5 })));
        assert!(state.apply(Event::CategoryDeleted(Deleted { id: 4 })));
        assert!(state.apply(Event::UserDeleted(Deleted { id: 8 })));
        assert!(!state.apply(Event::UserDeleted(Deleted { id: 8 })));
        assert!(!state.roles.contains_key(&5) && !state.categories.contains_key(&4));
        assert!(!state.members.contains_key(&8));
    }

    #[test]
    fn voice_cues_ignore_other_rooms_restatements_and_competing_streams() {
        use crate::Sound;
        let mut state = state(vec![MEMBER_ROLE]);
        let mut seat = VoiceMember {
            channel_id: 10,
            user_id: ME,
            state: Default::default(),
        };
        state.apply(Event::VoiceJoined(seat));
        seat.user_id = 8;
        assert_eq!(
            state.sound(&Event::VoiceJoined(VoiceMember {
                channel_id: 11,
                ..seat
            })),
            None
        );
        assert_eq!(
            state.sound(&Event::VoiceJoined(seat)),
            Some((Some(10), Sound::Join))
        );
        state.apply(Event::VoiceJoined(seat));
        assert_eq!(state.sound(&Event::VoiceJoined(seat)), None);
        seat.state.webcam_enabled = true;
        assert_eq!(
            state.sound(&Event::VoiceStateUpdated(seat)),
            Some((Some(10), Sound::StreamStarted))
        );
        state.apply(Event::VoiceStateUpdated(seat));
        assert_eq!(state.sound(&Event::VoiceStateUpdated(seat)), None);
        seat.state.sharing_screen = true;
        state.voice.get_mut(&ME).unwrap().state.webcam_enabled = true;
        assert_eq!(state.sound(&Event::VoiceStateUpdated(seat)), None);
    }

    #[test]
    fn voice_seats_follow_joins_moves_and_lost_channels() {
        use ripcord_protocol::{VoiceLeft, VoiceState};
        let mut state = state(vec![MEMBER_ROLE]);
        let seat = |channel_id, user_id, mic_muted| VoiceMember {
            channel_id,
            user_id,
            state: VoiceState {
                mic_muted,
                ..Default::default()
            },
        };
        assert!(state.apply(Event::VoiceJoined(seat(10, ME, false))));
        assert!(state.apply(Event::VoiceJoined(seat(11, 8, false))));
        assert!(state.apply(Event::VoiceStateUpdated(seat(10, ME, true))));
        assert!(state.my_voice().unwrap().state.mic_muted);
        // A move arrives as a leave of the old channel and a join of the new
        // one; a late leave of the old channel must not drop the new seat.
        assert!(state.apply(Event::VoiceJoined(seat(11, ME, true))));
        assert!(!state.apply(Event::VoiceLeft(VoiceLeft {
            channel_id: 10,
            user_id: ME,
        })));
        assert_eq!(state.voice_members(11).len(), 2);
        // Losing sight of a channel drops everyone in it.
        assert!(state.apply(Event::ChannelDeleted(Deleted { id: 11 })));
        assert!(state.voice.is_empty());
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
