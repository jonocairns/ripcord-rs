# 2. Keep replies safe through changes

**Requires [1](01-first-reply.md).** [PRD T2, T3, T9–T11, T13–T14](../PRD.md) · [Mutation contract](../architecture.md#write-and-delete-under-the-same-rules)

An author can edit or delete a reply, another member can react, and a moderator can remove the original without deleting everyone else’s discussion.

## Work

- Extend [message hydration and updates](../../../crates/server/src/chat.rs), [preview completion](../../../crates/server/src/preview/mod.rs) and [files](../../../crates/server/src/files.rs) to respect the stored timeline. Support channel uploads, previews, reactions, edits and scoped typing. Keep the DM restrictions. Capture scope before deleting rows.
- Keep anchor counts, latest activity and the DM inbox correct through ordinary deletion, final-file removal, [account deletion](../../../crates/server/src/rpc/users.rs) and cascading cleanup. Remove all copied display data when the original disappears. Keep the ID-only anchor while replies survive.
- Extend [access transitions](../../../crates/server/src/access.rs) to invalidate reservations on generation change. Cover group leave, role and channel override changes, and blocking. Cancel watches and invalidate stale views and file access. A send-only restriction preserves reads and status checks.
- Exclude the destination from quota cleanup, plan enough alternative space before deleting any files, and use the scoped deletion path for evictions. Keep the preview safeguards from [slice 0](00-prerequisites.md) for replies.
- Extend slice 1’s reservation to upload promotion. Keep file and network work outside transactions, recheck access at commit and follow the lock order. Version summary replacements and removals beyond the lifetime of an anchor.

## Exit checks

- [ ] Edit, react, remove a preview and delete the latest reply during a delayed preview fetch. No main post, duplicate, stale count or resurrection. No reply typing in main chat or a sibling thread.
- [ ] Race original deletion against the first send. Delete an attachment-only root, then the last reply. Check the surviving discussion, placeholder, final cleanup, storage quota and download denial.
- [ ] Delete the last reply, restart the thread on a surviving original and deliver the old removal late. The new summary survives. Race duplicate submissions of one upload and interrupt promotion. Verify `pending`, at most one attached copy, no orphan after cleanup and no second promotion on status checks, including after expiry.
- [ ] Extend the [quota scenario](../../../crates/e2e/src/messaging.rs). Make the oldest file the only content of the first reply’s original. With enough alternatives, evict only eligible files and keep the root downloadable. Without enough, fail without eviction or consuming the upload. Repeat with a deleted original and one file-only reply. Verify files, summaries, watcher events and no empty destination.
- [ ] Pause after selecting a page, delete a reply with files and reactions and resume. Both event orders must remove the row and its summary contribution. Repeat the delayed-fetch, saved-link and cached-thumbnail checks from slice 0 on a private reply.
- [ ] Remove private access during an upload. Saved links, thumbnails, range requests, history, typing and events all stop. An authorised second reader still works. An Owner outside a group cannot inspect or moderate it.
- [ ] Leave a group, block a pair, retract an existing reaction and delete an account with posts in multiple conversations. Verify the distinct outcomes in the PRD.

Next: [unread threads](03-unread.md).
