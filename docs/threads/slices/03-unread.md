# 3. Recover an unread thread

**Requires [2](02-lifecycle.md).** [PRD T3–T6, T10–T14](../PRD.md) · [Read rules](../architecture.md#read-state-is-independent-of-visibility) · [Recovery](../architecture.md#clients-recover-from-missed-events)

Someone on two devices can find an old discussion after reconnect, open it at the first unread reply and clear only what they reached. Finish the shared contract here so both UI slices can work independently.

## Work

- Separate automatic follow eligibility from private read progress. Add mention parsing, list filters and monotonic `threads.markRead`. Clear attention and progress in the transaction advancing the access generation. Retain the generation even after the last follow disappears. Keep the feature off in Preview.
- Reconstruct [ready](../../../crates/server/src/gateway.rs) totals from indexed existence checks. Update online totals on transitions into or out of unread for the affected root. Batch exact counts for displayed pages only. Batch private delivery alongside summaries and watched content, without a hub scan per follower.
- Implement page reconciliation and independent positions in the [Rust client](../../../crates/client/src/state.rs). Extend the one-snapshot rule to list excerpts, private counts, read positions and revisions. Compare access generations before restoring any work. Expose these values, submission outcomes, lag and typed operations through [UniFFI](../../../crates/ffi/src/lib.rs). Verify Swift binding generation on the Mac.
- Check query plans for a room with many old roots and one recent reply. Record query count, snapshot size and memory against the [existing budgets](../../plan.md#memory-budgets). No page should issue a query per root or hydrate every reply on connect.

## Exit checks

- [ ] Use the architecture’s 41/44/48/52 example. Repeat in a group, a two-member group and a pair. Include a mention in code, a real mention, an edit adding a mention and a self-send. Verify recipient sets and exact counts.
- [ ] Place the first unread beyond one page. Open main chat, prefetch, jump to latest and reconnect. The gap remains. Read through one reply, then race stale and newer reads on two devices. Only that root advances, and no bystander gets a read event.
- [ ] Delete the last unread between row selection and hydration. Both event orders converge to the same history, summary, list and zero total without further activity. Repeat with access revoked before the response. No stale snippet, draft or badge returns.
- [ ] Park a draft and upload with zero unread, no follow or saved position. Disconnect, revoke the final grant, restart the server and regrant without posting. History returns but old work, delayed results and stale claims cannot. Repeat with a second role preserving read access and with write-only loss. Both controls retain drafts.
- [ ] Stall the shared state consumer with a watched thread open, leaving the socket draining. Overflow the bounded client queue. Verify fresh `ready`, restored watch, exact totals, history and no premature read. Repeat with a revoked viewer and confirm no watch or cache returns.
- [ ] Move a page-three thread to page one between fetches, then delete its newest reply. Change Unread membership on another device. After refresh compare the full ordered IDs against a fresh listing, including missing rows and duplicates.
- [ ] Pause device B after its reconnect snapshot captures one unread thread but before `ready` arrives. Read its final unseen reply on A. Resume B. Without any further activity B must show zero unread and still follow the thread. The next incoming reply must restore the badge on both devices.
- [ ] Race sign-in and watch registration against a reply and a delete. Delay an older total from a different root. Drop live state and rebuild from storage. Both devices converge without exposing private fields. Test slow-consumer recovery and check that ordinary sends do not scan unrelated follows or write per follower. Compare with [performance targets](../PRD.md#performance-targets) before revising the estimate.

Next, in parallel: [desktop](04-desktop.md) and [iOS](05-ios.md).
