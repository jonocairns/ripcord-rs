# 6. Verify threads across desktop and iOS

**Requires [desktop](04-desktop.md) and [iOS](05-ios.md).** [PRD T1–T14](../PRD.md) · [Client recovery](../architecture.md#clients-recover-from-missed-events)

Test the current server and both clients together with disposable data. Sign the reader into both devices and use separate accounts for a sender and a non-member.

## Cross-client acceptance

1. Start with an existing database. Create two discussions in a private channel, pair and group. Fill one with more than a page of replies. Take the reader offline, bury the original and post another reply. Reconnect on iOS. Main chat stays clean and Unread leads to the first gap.
2. Read part on iOS, continue on desktop and check iOS clears only that thread. Repeat in reverse. Interrupt a send after commit and before acknowledgement. Verify one delivery, one summary update and no ordinary message event.
3. Delete an original and its last reply, remove an account, leave a group and revoke a channel with a file open. Check independent access on both devices, including old links and delayed history. Inspect diagnostic output with distinctive fake content for forbidden data.
4. Reconnect with the thread capability absent from the test snapshot. Confirm both clients hide thread controls and neither sends the pending reply into main chat.
5. Repeat the [lost acknowledgement](01-first-reply.md) and [zero-unread revoke and regrant](03-unread.md) checks across both clients, including expiry, restart and a retained-reader control. Check [preview access](00-prerequisites.md) on both main messages and replies. Force [quota eviction](02-lifecycle.md) while posting the first attachment reply.

## Repeatable load test

Automate a seeded, disposable run against the real server on representative self-hosted hardware with disk-backed SQLite WAL, normal permissions and rate limits. Use the [PRD workload and thresholds](../PRD.md#performance-targets). Record hardware, storage, versions, seed and invocation. Keep this separate from quick unit tests.

1. Populate the busy conversation with a mix of originals and replies, including the hot thread. Give the heavy reader mostly quiet follows and repeat with many unread. Exercise both stores, private channels, pairs and groups. Include equal timestamps, deletions and one reader on two devices.
2. Keep the target connections open. After a minute of warm-up, distribute sends across enough accounts to sustain the target for ten minutes. Then run three ten-second bursts with a minute between them. Mix ordinary chat and replies, with a hot thread, concurrent typing, reads, reconnects and an active voice call. Keep a quiet room as a control. Record offered, accepted and committed rates, errors, backlog and drain time.
3. On the shipped SQLite build, compare a hot thread with 100,000 incoming replies, the same number authored by the reader, and one incoming reply at the end of a self-authored run. Exercise first unread, deletion and read advances. Have multiple followers display the root in chat, the list and open history. Measure exact-count queries per second, rows or VM work, duration, coalescing and read-pool wait against a passive-reader control. Check counts after activity stops.
4. During sustained and burst traffic reconnect multiple heavy readers simultaneously while sending in a quiet DM. Compare with no reconnects. Sample at least 100 operations per path per phase, pooling bursts separately. Report p95 by store and path: history SQL through row fetch for 50 messages, writer **request** through commit, and complete per-reader unread reconstruction. Force cold reader state as well as a second device sharing a warm set.
5. Separately time first lock request through commit, `message_updates` and `visibility` waits, writer queue and execution, snapshot construction, hydration, enqueue, acknowledgement, read sync and peer delivery. Separate upload work. Compare quiet-DM latency and progress with the control before deciding whether to move reconstruction outside the global guard. Never present writer timing alone as user latency.
6. Compare query plans, writes, connection scans, bytes by audience, snapshot and unread-set sizes and peak memory. Independently stall a network reader and the shared state consumer behind a draining socket. Measure queue high-water marks in frames and bytes, overflows and recovery time. Healthy peers must keep progressing. After resync and drain compare watches, accepted logical sends, ordered pages, badges and summaries to independent database reads. No passive session receives a live reply body and no bystander sees private state.

## Exit checks

- [ ] Publish a result against every PRD target for sustained and burst traffic. Record misses and their workload before changing the design or the targets. A missing run or unresolved miss blocks performance sign-off. Never substitute warm in-memory SQL timings.
- [ ] Record the revision, platform, evidence and result for each path above. Run [suite selection](../../../scripts/suites.sh) on the committed revision and pass every selected suite, including Mac desktop and iOS when selected. Obtain independent review for each slice. A missing required run blocks release.
- [ ] Check [memory budgets](../../plan.md#memory-budgets), large-room pagination, sign-in payload and message delivery under concurrent typing and calls. Confirm no new notification permissions or hidden message logging.
