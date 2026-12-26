# 1. Exchange the first reply

**Requires [0](00-prerequisites.md).** [PRD T1–T3, T10–T14](../PRD.md) · [Storage](../architecture.md#two-stores-one-message-contract) · [Wire contract](../architecture.md#additive-websocket-contract)

Two signed-in test clients can reply to an existing post and fetch that thread without changing the main timeline. Exercise a private channel, a pair and a group through the same public methods.

## Work

- Extend [Rust migrations](../../../crates/server/src/db.rs) and the [DM schema](../../../crates/server/src/direct.sql). Add the root relationship, anchor, separate partial indexes and tuple cursors. Exercise existing databases and fresh creation.
- Persist reader-specific access generations separately from attention. Implement the effective visibility transition in the access transaction, including offline accounts. Include generations for every readable conversation in test snapshots and live grants. Reject stale operations at admission and commit.
- Reserve the submission key before destructive work. Commit the reply, anchor, revision and outcome together. Publish only after commit. Retain outcomes for 24 hours and add [read-only status resolution](../architecture.md#uncertain-sends-can-only-check-status) before fresh-send checks. Never automatically resend an uncertain attempt.
- Pass one read transaction through main and reply page selection, hydration and revision capture. Keep committed payloads consistent with their revisions. Extend the same boundary to each field added in slices 2 and 3.
- Add reply and history methods, session watch, summary and created events through [protocol](../../../crates/protocol/src/methods/messaging.rs), dispatch, Rust client and [messaging scenarios](../../../crates/e2e/src/messaging.rs). Register names, diagnostics and new wire samples in the same change. Leave existing fixtures intact.
- Reuse [send validation](../../../crates/server/src/rpc/messages.rs) and [direct contact checks](../../../crates/server/src/rpc/directs.rs). Filter replies out of all main history, count and cursor paths immediately. Reject attachments until slice 2 wires their lifecycle. Keep new calls inaccessible outside the test rollout.

## Exit checks

- [ ] Old rows keep their IDs, format and order after two starts. Interleave posts with same-time replies across two roots. Page both ways at limit one without duplicates, skips or empty main pages. Include negative IDs.
- [ ] Compare first and deep page plans for both stores with 50,000 originals and 500,000 replies. Confirm range seeks without a temporary sort, including when one thread dominates recent activity. Time against the [targets](../PRD.md#performance-targets).
- [ ] Race two first replies and check a lost acknowledgement. One anchor, two replies, two live arrivals for a watcher and no main unread increment. A passive viewer receives only summaries. Reject a nested root, wrong room, wrong store, system row, blocked pair and non-member without revealing existence.
- [ ] Drop the acknowledgement at commit. Check `threads.submissionStatus` before and after server-side expiry, with the reply retained and deleted. Expect `committed` or `gone` before expiry and `unknown` afterwards. Include a missing key, pending claim, exhausted send limit, lost send grant and wrong reader. No check creates a row or emits an event. A confirmed new send requires a fresh key and send access.
- [ ] Pause after selecting history, commit a change, then resume hydration. The page describes one revision. Deliver its event before and after the page and compare final state. Repeat for a delayed mutation response.
- [ ] Without the thread capability the client sends no reply request. A rejected reply never appears in main chat.

Next: [message lifecycle](02-lifecycle.md).
