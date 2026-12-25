# Direct messages on desktop and iOS

**Proposal.** Members of one Ripcord server can message each other or a small group without asking an admin to create a private channel. Both apps use the existing chat screen. Only participants can discover the conversation or read it through Ripcord, even when someone else owns the server.

The most important rule is that **adding someone starts a new conversation**. If Alice and Bob start a group with Charlie, their original DM stays where it was. Charlie sees an empty history. Nobody has to decide which earlier messages or files are safe to share.

## Starting and finding a conversation

- Choose **Message** on a member's profile or row, or **New message** beside **Direct Messages** above the channel list. The picker includes offline members and excludes yourself and banned accounts. It works even if you have no visible text channels.
- Pick one person to resume your DM or open an empty draft. The first send creates the DM. Opening a profile or abandoning a draft never creates an inbox entry for the other person.
- Pick 2–9 other people to create a group of 3–10 including yourself. Show everyone who will receive the message before confirming. Groups can have the same participants and different histories.
- List conversations by latest message, with an unread indicator. Show a person's name, avatar and presence for a DM. Show a group name or the other participants' names, a composite avatar and a participant count for a group. The member panel lists only participants.
- Keep the current voice call running when switching conversations. Keep drafts, pending uploads and late send results with their original destination. On failure, preserve the draft and offer retry without silently resending.

Use the same Markdown, emoji, reactions, typing indicators, paged history and author edits and deletes as channel chat. Limit mention suggestions to participants. Reading on one device clears unread state on your other devices, without sending read receipts to anyone else. An offline device catches up on reconnect. There are no background push alerts in this release.

## Who can see what

| Action | Proposed behaviour |
|---|---|
| Start or send | Require the server's global `SEND_MESSAGES` permission and an eligible account. Check membership on every operation against an existing DM. Keep existing rate limits and feature permissions. |
| Rename a group | Any current participant can change or clear its name. A one-to-one DM always uses the other person's name. |
| Add people | Preselect the current participants and confirm **Start new group**. Copy no messages, files or drafts. Leave the original conversation unchanged. |
| Leave a group | Confirm loss of access. Remove the conversation on all the leaver's devices and stop history, file and event access. Two remaining people still have a group distinct from their DM. A sole remaining member can read the history or leave. |
| Moderate | Owners and moderators have no special DM access. Even as participants they can edit or delete only their own messages. They can still moderate accounts server-wide. |
| Kick or ban | A kick ends the session. A ban blocks access and new one-to-one sends to that person. Other group members can keep talking. |

The server stores readable messages. Operators with database or backup access can read them. Leaving cannot recall copies someone already downloaded. Keep message bodies out of activity logs. End-to-end encryption, cross-server DMs, calls inside DMs, removing other participants and adding people to an existing history are outside this release.

## Share chat, separate membership

Use `Direct` and `GroupDirect` as distinct [channel kinds](../crates/protocol/src/model.rs). [Discord](https://docs.discord.com/developers/resources/channel#channel-object-channel-types) exposes this distinction, and [Mattermost](https://github.com/mattermost/mattermost/blob/master/server/channels/store/sqlstore/channel_store.go) stores direct channels alongside other channels. Ripcord's [private-channel rules](../crates/protocol/src/access.rs) admit owners, so two user overrides cannot enforce DM privacy.

- Add an indexed `channel_members` table for DMs with unique `(channel_id, user_id)` rows and a reverse lookup by user. Enforce one direct channel per sorted user pair with a unique database key. Create the channel, memberships and first direct message atomically. Never infer the conversation kind from its current member count.
- Reuse the [message operations](../crates/server/src/rpc/messages.rs), reactions, read states and history indexes. Resolve DM access from membership before role checks. Exclude DMs from categories, channel administration and [server-wide visibility calculations](../crates/server/src/access.rs). Route events to eligible participant sessions only, including during password resets.
- Add a first-send operation addressed to a peer, plus group creation, rename and leave operations, to the existing WebSocket protocol. Use the channel ID for subsequent sends. Include only the caller's conversation summaries in an optional `ready` section. Hide DM controls on older servers. The [Rust client](../crates/client/src/state.rs) tracks membership and unread state. Both apps reload open history on reconnect or event lag.
- Scope [unread queries](../crates/server/src/chat.rs) to visible conversations. Advance each reader's cursor only through messages actually seen. Check query plans with many unrelated DMs: opening an inbox must not scan everyone else's history.

## Decisions before release

1. **Rollback.** The [port plan](plan.md#kept-from-the-current-app) promises that v2.8 can reopen the database. Older servers don't enforce DM membership. Before writing DMs into shared tables, prove that rollback keeps them private or agree on a new rollback policy. If neither is possible, isolate DM storage while retaining the shared chat interface.
2. **Files.** The [current download route](../crates/server/src/file_routes.rs) accepts signed links. Require authenticated membership for DM downloads, including thumbnails and range requests. If that work slips, ship without DM attachments. A copied link alone must never grant access.
3. **Retention and unwanted contact.** Proposed defaults for a trusted server: deleting an account deletes its one-to-one conversations for both sides and removes it from groups. Confirm that policy and whether open-registration servers need blocking or message requests before enabling DMs there.

## Implementation slices

Each PR includes its own tests. Resolve rollback before the first storage PR. Keep the desktop and iOS work independent once the shared client contract lands.

| PR | Deliverable | Acceptance check |
|---|---|---|
| 1. Storage and access | Additive migration, membership queries, pair uniqueness and DM exclusions from channel management. | Adopt a v2.8 database. Reject duplicate pairs in either order. Ordinary private channels keep their existing rules. |
| 2. One-to-one messaging | Add the protocol, server handlers, participant delivery, inbox and Rust client state. Reject DM uploads until file access lands. | Simultaneous first sends create one DM with both messages. Unread state agrees across devices after restart. An unrelated owner gets no metadata, events or history, even with a known ID. |
| 3. Group lifecycle | Create, rename, start a new group and leave. Update all affected sessions. | Enforce the size limit and distinct participants. Charlie never sees old history. Leaving during a send revokes access and never merges a group into a DM. |
| 4. Attachments | Enforce membership on file access. Enable DM uploads only when clients support authenticated downloads. | Participants can download. A non-member or former member with the same URL cannot. Existing channel links still work. |
| 5. Desktop | Add the GPUI inbox, member actions, picker and group controls to the [chat view](../crates/desktop/src/chat.rs). | Headless flows cover sending, unread state, switching with a draft or upload in flight, and leaving during a call. |
| 6. iOS | Extend [UniFFI](../crates/ffi/src/lib.rs), regenerate bindings and add the same flows to [SwiftUI navigation](../ios/Ripcord/ChannelListView.swift). | Simulator tests cover initiating, replying, paging, reconnect and loss of membership. Verify a desktop-to-iOS round trip. |

Allow **9–16 engineer-days** for one engineer familiar with the code, including macOS and iOS simulator verification. This assumes shared storage, the existing chat UI and no new blocking or recovery system. Re-estimate if rollback requires separate storage. Run `scripts/check.sh` and `scripts/e2e.sh` for each implementation PR, plus `scripts/e2e-ios.sh` for iOS changes.
