# Thread architecture

The [PRD](PRD.md) defines what people see. This design keeps the existing conversation as the security boundary. A thread is a second timeline identified by `(channelId, rootId)`, never a row in `channels`. The server owns membership, history, summaries and read positions. Rust reconciles them; desktop and SwiftUI decide what was visible.

## Shared safeguards before threads

**Preview images.** The signature on [the image route](../../crates/server/src/preview/mod.rs) binds a message and remote URL. Separately authenticate `x-token` and require current `ViewChannel` on the stored message’s channel using [attachment policy](../../crates/server/src/file_routes.rs). Verify the exact signed path is still in the live card. Check before queueing, after the permit wait and immediately before returning bytes after a remote fetch. Release guards during waits. Deny missing, inaccessible or superseded cards without disclosing private metadata. Send `Cache-Control: private, no-store`.

Use a dedicated [signed-in client](../../crates/client/src/auth.rs) request for the configured server’s exact `/preview-image` path and its signed query. Reject other origins, userinfo, fragments and redirects. Never send credentials to the upstream image host. Leave attachment and public paths distinct. Scope decoded images and pending loads to account, server, connection, conversation and card. On access loss, card removal or replacement, logout or reconnect evict them and ignore stale completions, even when a URL is reused.

**Slow consumers.** Bound the [event channel between the socket and shared state](../../crates/client/src/connection.rs) by frame count and retained bytes, including events buffered while pages load. Use non-blocking enqueue. On overflow invalidate that connection, discard its backlog, end pending requests as uncertain and wake the [state loop](../../crates/client/src/client.rs) independently of the full queue. Never block socket progress or silently skip a durable event. Reconnect with existing backoff. Pause read acknowledgements until a new `ready`, access check, watch registration and visible history refresh complete. Measure both client and server queues independently.

**Ordinary unread during reconnect.** [Queue registration](../../crates/server/src/gateway.rs) precedes unread selection. A [channel create](../../crates/server/src/rpc/messages.rs) can appear both in the snapshot and in the queue. Maintain the highest committed main message ID per channel in the insert transaction. Deletion never lowers it: `MAX(id)` over surviving rows would miss a queued post deleted before the snapshot. Capture this boundary for each visible channel alongside its unread count in one SQLite snapshot. Suppress the [extra unread increment](../../crates/client/src/state.rs) for creates through that fixed boundary on this connection. Do not advance it on live arrivals, confuse it with a read receipt, or suppress delivery to a history view that still needs the row. Keep the existing DM ordering guarantee.

## Two stores, one message contract

Use [Rust-only migrations](../../crates/server/src/db.rs). Keep the original Drizzle files unchanged. Upgrade existing databases as well as fresh ones. Preserve [negative DM IDs and physical separation](../../crates/server/src/direct.sql). Apply the same shape separately to `messages` and `direct_messages`:

| Data | Lifetime and access path |
| --- | --- |
| Nullable `thread_root_id` on a message | NULL means main history, including every old row. A reply stores the original ID, never the previous reply. Use the two partial indexes below. |
| Thread anchor keyed by conversation and original ID | Create on first accepted reply. Reference the owning conversation with cascade, **not** the original row. Keep only IDs, surviving count and latest reply ID. Index by conversation and latest reply ID. Join the original for display. An absent original means deleted. No shadow copies of text, author, files or previews. |
| Private state keyed by user and anchor | Independent nullable fields for first eligible reply ID (inclusive) and read-through ID. Index by user and conversation for reconstruction and by conversation and root for delivery. Cascade on anchor or account deletion. Neither ID references a deletable reply row. |
| Revisions outside the anchor | Keep a public activity revision per conversation and a private progress revision per reader and conversation. Both survive removal of the last reply. Never expose another reader’s progress or advance the public revision for a read. |
| Access generation | Persist a monotonic generation per reader and conversation, default zero until first loss. Keep it independently of anchors, follows and read positions until conversation or account deletion. |
| Reply submission key | A random client-generated ID for one logical send. Enforce uniqueness per author, conversation and root. Bind reservations and outcomes to the reader’s access generation. Store outcome and message ID, no body or file names. Never log the key. |

Reply IDs increase in both stores, including negative IDs. Use ID order for replies, list activity and read positions; timestamps are for display. Never use zero as a DM cursor. Batch summaries for a main page, not a query per post. Fetch excerpts only for an authorised list page. Derive “Message deleted” from an existing anchor and a missing root. A stale ID by itself can never create an anchor.

### Main history must not scan replies

Apply this pattern in both stores with distinct index names. Keep the all-message access path for DM recency. Use `thread_root_id IS NULL AND (created_at, id) < (?, ?)` after the conversation predicate in [main history](../../crates/server/src/rpc/messages.rs), ordered by both fields descending. Seek replies by conversation, root equality and an exclusive ID boundary. Check both directions with equal timestamps and negative IDs.

```sql
CREATE INDEX messages_main_history ON messages(channel_id, created_at, id)
    WHERE thread_root_id IS NULL;
CREATE INDEX messages_thread_history ON messages(channel_id, thread_root_id, id)
    WHERE thread_root_id IS NOT NULL;
```

Why both? With 50,000 originals and 500,000 synthetic replies, SQLite 3.45.1 chose the unrestricted reply index and a temporary sort even after adding the main-only index. Restricting both indexes removed the sort. Tuple comparison also avoided walking newer pages. These warm in-memory plans motivate [slice 1’s regression check](slices/01-first-reply.md), not a capacity claim.

### Write and delete under the same rules

Keep the [single WAL writer](../../crates/server/src/db.rs). When locks overlap, acquire `message_updates` before `visibility`, then the writer. [Preview completion](../../crates/server/src/preview/mod.rs) already holds the first while publishing. Avoid reacquiring visibility in a helper. Keep visibility through authorised queue insertion, never through socket I/O. Do not hold these guards or an open transaction across upload promotion or network requests.

1. Authenticate, check current conversation read access and match the caller’s access generation. Resolve existing submissions first, even if the root has since disappeared. Only a new send consumes [send limits](../../crates/server/src/rpc/messages.rs) and requires send permission, [DM contact checks](../../crates/server/src/rpc/directs.rs) and a valid destination. Require a top-level user post in this store and conversation or a surviving anchor with a deleted original. Reject system rows, nested replies, cross-room IDs and first replies to deleted posts. Return the same unavailable error for absent and inaccessible targets.
2. Atomically claim the key before [promotion](../../crates/server/src/files.rs) consumes temporary files. A concurrent loser reads the winner’s outcome. With no files, claim and finish in one transaction. Otherwise commit the reservation first, promote outside the transaction, then recheck claim ownership, generation, permissions, send policy and root in the final transaction. On interruption fence the abandoned owner before releasing its reservation. Reconcile committed outcomes, clean unattached files and request re-upload if needed. A live claim cannot expire beneath its owner.
3. Commit the reply, attachment references, anchor, new eligibility, activity revision and successful outcome atomically. Retain the outcome for 24 hours from commit even after acknowledgement, reply deletion or anchor removal. Only publish after commit, to current readers. Failure to deliver a response after commit is an uncertain send, never a definitive rejection.
4. Route every mutation by the stored row, including reactions, moderation, async link updates, storage cleanup and removal of the last file. Capture the scope **before** deletion. Maintain the anchor count and latest ID on reply insert/delete, including foreign-key cascades (SQLite triggers in each store are one option). Delete the anchor and its attention when empty. Deleting a root hard-deletes its own content normally. Its replies retain the anchor. Deleting a conversation removes everything in it.
5. For [account deletion](../../crates/server/src/rpc/users.rs) capture affected conversations before the cascade, recompute affected activity and invalidate surviving readers’ cached pages, including original excerpts. Honour pair deletion and existing group-leave semantics. Test the race between deleting an original and the first reply: either the reply commits first and survives, or it fails. Never create an unreachable discussion.

**Quota eviction.** Under the promotion lock, plan the complete oldest-first eviction set before deleting anything. Exclude the destination root’s files and, for a deleted original, protect the remaining replies that keep its anchor alive. If the other eligible files cannot free enough space, fail before eviction or consuming the temporary upload. Revalidate the claim, access generation, plan and destination in the same short write transaction as the eviction rows. Apply step 4 to every affected timeline, publish after commit and remove bytes outside the transaction. An independent deletion may still win before the final send; never recreate the destination.

### Uncertain sends can only check status

After possible transmission, keep the original submission ID and freeze that attempt. Reconnect, timeout, queue overflow and **Check status** use `threads.submissionStatus` only. Never replay the creating request, infer success from matching text or rely on a client clock. A failed lookup remains uncertain. Lookup requires the original author, current read access, matching generation and exact conversation and root, but no current send grant. It never reserves a key, promotes files, advances a cursor or publishes an event.

| Server result | Client action |
| --- | --- |
| `committed` with canonical reply | Merge by ID once. Clear the pending attempt without erasing newer draft text. |
| `gone` (retained success, message deleted) | Report removal. Never recreate it, even when the anchor is gone. |
| `pending` | Keep waiting or check again. No second owner or send. |
| `unknown` (absent, abandoned or expired) | Refresh authorised history. Warn that delivery is uncertain. Only explicit **Send as new** creates a fresh ID after checking the destination and write grant. A late success before confirmation cancels that action. |

For a definitive rejection or local failure before transmission, **Retry** starts a new attempt. Loss of read access or generation mismatch discards the attempt instead. A write-only restriction allows checking status but never sending.

## Additive WebSocket contract

Keep [version 1 samples](../../crates/protocol/tests/wire.rs) intact. A present `ready.threads` advertises support. Include `{channelId, accessGeneration, activityRevision, progressRevision, unreadThreads}` for **every** currently readable text channel and DM, even with no attention or zero unread. Send the same reader-specific state on a live grant before accepting restored work. Never enumerate hidden conversations or send all roots. Keep the capability and methods disabled on partial production builds.

All scoped thread requests, page cursors, results and deliveries carry the reader’s `accessGeneration` in their envelope, omitted from the shorthand below. Stamp shared events per recipient at enqueue without exposing other readers’ generations. Match the generation at admission and at commit. Clearing a connection’s watch always works.

| Request | Result and boundaries |
| --- | --- |
| `messages.list` (existing) | Filter to main rows **before** cursor and limit. Attach optional `{replyCount, latestReplyId, latestAt}` and caller-specific `newCount` for active roots. Keep private fields out of shared message broadcasts. |
| `threads.list(channelId, filter, cursor? / aroundRootId?, limit?)` | Unread or All. Return current excerpts, summaries and caller’s new counts by descending latest surviving reply ID. Revalidate access on every page. Return cursors in both directions, scoped to reader, conversation, filter and list revision. Allow restarting around a visible root. |
| `threads.watch(target?)` | Replace this connection’s active `(channelId, rootId)` after checking visibility and root, or clear it. Acknowledge registration before the client requests initial history. No follow or read side effect. |
| `threads.history(channelId, rootId, before? / after? / at?)` | Return the original or deleted marker separately from a bounded contiguous page of replies, page cursors in both directions, first unread ID and caller’s read position. Default around first unread or latest. Support opening a live original with no replies. Use exclusive cursors and inclusive `at`; reject conflicting directions. |
| `threads.reply(channelId, rootId, submissionId, content, files)` | Create once for a new attempt. Return the canonical reply with `threadRootId` or resolve an existing claim. Never retry via `messages.send`. |
| `threads.submissionStatus(channelId, rootId, submissionId)` | Read only. Return [the existing outcome](#uncertain-sends-can-only-check-status), including `unknown` for missing records. Never fall through to create. |
| `threads.markRead(channelId, rootId, throughReplyId)` | Validate a surviving reply in that exact timeline. Advance monotonically, return authoritative caller state and sync all their sessions. Refresh on a deleted target. Never advance the room cursor. |
| `threads.typing(channelId, rootId)` | Reuse send checks, throttle and expiry. Only display in that open thread. Never publish main typing for a reply. |

Keep [edit, delete, preview and reaction methods](../../crates/protocol/src/methods/messaging.rs) by ID with the usual checks. Root edits and deletes retain their existing events. No reply, including a background preview result, goes through a main message event. DM activity must update independently of `message.created`.

| Recipients at publication | Event contract |
| --- | --- |
| Current conversation readers | `thread.summaryChanged` replaces or removes a root summary, with both IDs and activity revision. No reply body, watch status or private counts. `thread.invalidated` requests a scoped refresh after bulk changes. |
| Authorised connections watching this root | `thread.replyCreated`, `thread.replyUpdated`, `thread.replyDeleted` carry both IDs and the corresponding committed change. `thread.typing` expires locally. A watch never grants access. |
| Every session of the affected reader only | `thread.readState` replaces that root’s read position and unread flag plus the conversation total and both revisions. Flag a changed exact count for refresh even when the total stayed the same. Bulk invalidation replaces the total and refreshes visible rows. |

Resolve [conversation viewers](../../crates/server/src/access.rs) once per change, intersect with watchers and affected online readers, then route the appropriate payloads in one [hub](../../crates/server/src/gateway.rs) pass. Avoid a `send_to_user` scan per follower, repeated role loads and hydrating bodies for passive viewers. Drop watches on switch, access loss or disconnect. Use bounded queues and the existing slow-client disconnect policy. A blocked connection must never stall another reader or silently lose a durable update.

Register new names in [method inventory](../../crates/protocol/src/method.rs), [event decoding](../../crates/protocol/src/event.rs), dispatch, wire fixtures, diagnostics and [end-to-end scenarios](../../crates/e2e/src/messaging.rs). Follow the [diagnostic allowlist](../diagnostics.md): fixed operation names, outcomes and bounded counts only. No message, thread, DM or submission IDs, snippets, mention targets, URLs or filenames in telemetry.

## Read state is independent of visibility

Apply [T4–T6](PRD.md#find-a-reply-without-losing-your-place) on the server. Resolve real mention tokens using the [message syntax](../../crates/protocol/src/messaging.rs), ignoring code and unknown or unauthorised IDs. Seed eligible users at first reply, then insert new participants and mentions at each send without moving an earlier start. Evaluate original mentions once when the thread starts. Ignore synthetic mentions from display names, edits to an active thread and reactions. Remove attention on lost access; regrant reveals history without replaying missed badges. A later reply or mention can follow again.

In pairs, include both members from the first reply. Elsewhere a missing eligibility boundary means no attention, even if a reader has saved progress. Reading never sets that boundary. Leave room for a later preference override (explicit follow, mute or unfollow) without changing progress. No preference column or controls are needed yet.

In the transaction changing access, compare effective visibility before and after for **all affected accounts**, including offline readers without stored state. On actual loss, insert or increment the durable access generation, clear eligibility and progress and invalidate upload claims. Keep the increment across restart and regrant. The [online publication loop](../../crates/server/src/access.rs) cannot do this alone. A second role preserving visibility or a send-only restriction leaves the generation unchanged. Evict affected caches and watches before subsequent publication.

Bind parked main and thread drafts, navigation, delayed responses, pending submissions and temporary upload associations to the original account, server, conversation and access generation. Never relabel an old operation with a current generation. On reconnect compare before display, watch restoration or status checks. Missing access or a changed generation discards old work, even if the conversation is visible again. A socket generation alone cannot detect that interruption.

For each eligible reader, an unread reply must survive, belong to that root, come from someone else, have `id >= firstEligible` and, when set, `id > readThrough`. These boundaries survive deletion of either referenced reply. Filter replies out of [channel counts](../../crates/server/src/chat.rs), newest main row selection, [DM counts and read-target validation](../../crates/server/src/rpc/directs.rs) and live main unread increments. Keep DM recency over both timelines.

Example: Maia posts a root. Sam replies at 41; Lee mentions Jo at 44; Jo posts at 48; Sam replies at 52. Jo has **two** new replies (44 and 52). Opening the channel or sending 48 clears neither. Seeing through 44 leaves one. A late acknowledgement through 41 cannot rewind progress. Deleting 52 clears Jo’s badge. A different thread in the room is unaffected.

### Count roots on reconnect and update one root at a time

The messages and private boundaries are authoritative. Keep a disposable set of unread root IDs per online reader and conversation on the server. Share it across that reader’s devices and release it after the last disconnect. Never transmit the set in `ready`.

| Trigger | Work |
| --- | --- |
| First connection, invalid cache or bulk deletion | In a consistent snapshot, select eligible roots with an indexed `EXISTS` for a qualifying reply. Group by conversation. Skip roots whose latest surviving ID cannot qualify. Do not assume the newest reply is incoming. |
| Reply | Resolve newly eligible readers and existing online followers of that root in a batch. Add the root for eligible recipients other than the sender. The sender’s earlier unread replies remain unread. No durable per-follower counter write. |
| Read advance or deletion | Recheck existence just for the reader and root, or for affected online readers of the deleted reply. Clear the root when none qualify. Capture recipients before final-anchor cleanup. Ignore duplicate and older read advances. |
| Main page, thread list or open thread | Batch exact incoming counts for the requested window. Seek the first qualifying reply for opening. Coalesce refreshes of visible rows when counts change. Never count a hot thread’s entire backlog for every recipient on each send. |

Only entering or leaving the set changes its size. Send absolute totals, including zero. Reading one of three replies still updates progress on the second device even though the room badge stays at one. On a cache miss reconstruct before publishing a total. Never assume an absent cache means zero. Measure worst-case set size and long runs of self-authored replies in [slice 6](slices/06-preview.md).

### Close the gap between a snapshot and live updates

1. Increment the activity revision in the same transaction as a public thread mutation, including deletion, recreation and bulk invalidation. Increment only the reader’s progress revision for a read advance. For `ready` thread state and each page, pass one SQLite read transaction through row selection, [hydration](../../crates/server/src/chat.rs), file references, reactions, previews, excerpts, summaries, read positions, counts and revision reads. Never mix independent pool queries. Capture mutation responses and event data at their write revision. If hydration runs later, verify the same revision in one snapshot or return fresh state and invalidate affected views. Never label stale rows with a newer revision.
2. Serialize updates to the online set and enqueue committed changes in order per conversation, including reads competing with replies. Never publish rolled-back changes. If a publisher falls behind or fails after a commit, invalidate the affected projection and refresh from storage, or force a fresh connection if even invalidation cannot be delivered.
3. Follow [gateway registration](../../crates/server/src/gateway.rs): register the queue before building `ready`. Start buffering before requesting a watch, then fetch history after registration. Install each snapshot with its revision boundary, then apply only newer buffered changes to the state it covers. Reconcile a new cache the same way; a second sign-in cannot overwrite a newer shared set. Queue overflow requires resync.
4. Compare revisions separately for each root summary, watched reply, private root state and conversation total. For a private value neither revision may move backwards. Refresh on conflicting revisions. The same commit can produce a summary, a full reply and a badge. Accept each once. A newer total for root B must not suppress a still-needed update to root A. Retain the removal revision while older requests can still return.

## Clients recover from missed events

Use a conversation plus optional root as the destination after resolving an existing peer DM. A first-contact draft has no thread. Keep [shared state](../../crates/client/src/state.rs) small: totals, capability and active pages only. Pass typed requests, IDs, cursors, summaries, invalidations and lag through [UniFFI](../../crates/ffi/src/lib.rs). Keep Swift and GPUI free of independent attention policy.

- Deduplicate by message ID across acknowledgement, page and live echo. Replace summaries, never increment them locally. A root preview refresh must not overwrite newer reply activity. Bind requests to session, access, destination and request generations. On lag or reconnect use a fresh [ready snapshot](../plan.md), restore the watch and refresh visible pages. Recheck capability and access before restoring drafts or retrying.
- Invalidate the list cursor chain when activity changes ordering or private progress changes Unread membership. Reject a stale cursor rather than silently skipping a root that moved from page three to page one. Coalesce refreshes and fetch a fresh window around the visible root, preserving its offset and filter. Fall back to a surviving neighbour or the first page. Keep scrolling usable during churn by requesting around the visible edge instead of repeatedly restarting from the top.
- Keep a fixed page budget per active timeline and list. Evict distant pages and release closed views, retaining only navigation anchors, drafts and pending submissions. Refetch a missing range before treating it as seen.
- Start at the earliest unread. Only acknowledge the contiguous visible run from there. Never skip over a missing page. A jump suspends advancement until the gap is visited. Debounce visible-bottom reports, cancel on cover or switch, and reconcile across devices by maximum confirmed position. Keep the caller’s draft separate from the last confirmed page.
- On `channel.deleted`, DM removal, logout or lost access, evict the relevant views, in-flight work, thumbnails and local navigation state. The server still checks every file fetch and range request. A stale response must not repopulate an evicted room.

## References

| Precedent | Decision for Ripcord |
| --- | --- |
| [Slack’s channel and DM experience](https://slack.com/help/articles/115000769927-Use-threads-to-organize-discussions), [posting](https://docs.slack.dev/reference/methods/chat.postMessage), [retrieval](https://docs.slack.dev/messaging/retrieving-messages) | One root, paged replies, attention by participation. Omit broadcast and global inbox. These APIs describe behaviour, not Slack’s storage. |
| [Discord thread experience](https://support.discord.com/hc/en-us/articles/4403205878423-Threads-FAQ), [membership and permissions](https://docs.discord.com/developers/topics/threads) | Borrow the side conversation, avoid a new server channel type and permission system. The [legacy design](../feature-inventory.md) was never shipped. |
| [Matrix receipts](https://spec.matrix.org/v1.19/client-server-api/#receipts) and [threaded receipts](https://spec.matrix.org/v1.19/client-server-api/#threaded-read-receipts) | Borrow private read-through markers, explicit main versus root scope and visibility before acknowledgement. Omit room-wide unthreaded receipts. |
| Zulip [topic policy](https://github.com/zulip/zulip/blob/c34b9078a0acf58b65bf3f3dd500ac9004468251/zerver/models/user_topics.py#L14-L55) and [message flags](https://github.com/zulip/zulip/blob/c34b9078a0acf58b65bf3f3dd500ac9004468251/zerver/models/messages.py#L574-L596) | Separate following from reading. Zulip records per-message flags. Ripcord’s contiguous rule permits one read boundary per root instead. |
| Zulip [queue registration](https://github.com/zulip/zulip/blob/c34b9078a0acf58b65bf3f3dd500ac9004468251/docs/subsystems/events-system.md#L207-L222) and [initial state reconciliation](https://github.com/zulip/zulip/blob/c34b9078a0acf58b65bf3f3dd500ac9004468251/zerver/lib/events.py#L2243-L2267) | Subscribe before fetching state and reconcile overlap. Use Ripcord’s existing socket queue instead of a polling API. |
| [Discord Gateway resume](https://docs.discord.com/developers/events/gateway#resuming) and [Slack Events API retries](https://docs.slack.dev/apis/events-api/#retries) | Discord can replay missed events on a resumed session. Slack retries failed HTTP deliveries with event identity. Ripcord takes fresh snapshots and deduplicates live echoes, without a durable replay log. |
| SQLite [partial indexes](https://www.sqlite.org/partialindex.html) and [scrolling windows](https://www.sqlite.org/rowvalue.html#scrolling_window_queries) | Separate history access paths and seek by tuple. Check plans on the SQLite build Ripcord ships. |
| [Dusk Quiet](../theme.md), [desktop messages](../../crates/desktop/src/messages.rs), [iOS chat](../../ios/Ripcord/ChatView.swift) | Reuse native hierarchy, inputs, accessibility and call surfaces. The mockup illustrates navigation and state, not a new component toolkit. |
