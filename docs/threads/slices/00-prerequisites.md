# 0. Protect preview images and bound incoming events

**Start here.** [PRD T2, T11, T13–T14](../PRD.md) · [File access](../../../PRD.md#4-losing-access-also-cuts-off-file-downloads) · [Shared safeguards](../architecture.md#shared-safeguards-before-threads)

Prove both changes with ordinary chat before adding thread traffic. Neither depends on enabling threads. Keep the server and both native clients in step.

## Work

- Apply [attachment authentication](../../../crates/server/src/file_routes.rs) to [preview images](../../../crates/server/src/preview/mod.rs). Keep signature, IP limit, fetch restrictions and content validation. Check the current card and reader before and after waits. Send `private, no-store` and keep public assets separate.
- Add an authenticated, same-origin preview download to the [Rust client](../../../crates/client/src/auth.rs) and [UniFFI](../../../crates/ffi/src/lib.rs). Route [desktop thumbnails](../../../crates/desktop/src/messages.rs) and [iOS images](../../../ios/Ripcord/Images.swift) through it. Clear decoded images and cancel stale completions on removal, access loss, account changes and reconnect. Do not relax the attachment URL validator.
- Bound the [socket-to-state queue](../../../crates/client/src/connection.rs) and make overflow invalidate that session before [reconnecting](../../../crates/client/src/client.rs). Exercise the actual state consumer, separately from the server send queue and UI subscriptions.
- Reconcile ordinary channel creates with the initial unread snapshot. A queued create already counted in `ready` must not increment the badge again. Keep history delivery independent of the badge decision.

## Exit checks

- [ ] Extend the [preview scenarios](../../../crates/e2e/src/messaging.rs) and image-permit tests. An authorised request succeeds without persistent caching. A copied link without credentials, an outsider, a revoked session and a tampered URL fail. A retained member still succeeds. Check both clients and a public avatar. Verify no credentials reach a redirect target or remote image host.
- [ ] Revoke access while queued and during a delayed remote fetch. Also replace the preview, remove it and delete the post mid-fetch. Return no stale bytes. Neither a cached image nor a late completion repaints after eviction.
- [ ] Pause the state consumer while the socket drains mixed events. Exceed the configured bound. Verify retention stays bounded, pending requests settle, the old backlog cannot overwrite the new snapshot, and normal message history and unread totals converge without another event. A healthy peer continues. Repeat with a watched thread in [slice 3](03-unread.md).
- [ ] Start caught up in a background channel. Pause recovery after queue registration but before unread selection. Commit and queue one incoming channel post, then finish `ready`. With no more traffic expect one unread and one history row. Repeat with the post committed just after selection. Exercise a concurrent DM send as a control, letting it finish after the snapshot guard releases.
- [ ] Queue the newest post and delete it before unread selection. Drain the queued create and delete. With no subsequent traffic expect zero unread and no history row. The committed boundary must survive deletion.

Next: [first reply](01-first-reply.md).
