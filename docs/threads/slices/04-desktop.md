# 4. Reply alongside desktop chat

**Requires [3](03-unread.md).** [PRD T1–T7, T9–T14](../PRD.md) · [Desktop mockup](../desktop.png) · [Interactive example](../mockups.html#channel/thread)

Open a thread while writing in main chat, reply, then return to the exact draft and position. There is only one active send target.

## Work

- Extend [destinations and parked drafts](../../../crates/desktop/src/chat.rs) and [message actions](../../../crates/desktop/src/messages.rs). Add the thread signal to channels and [DM navigation](../../../crates/desktop/src/chat/directs.rs), summaries under posts and Unread / All in the header. Include keyboard entry without hover.
- Reuse the [composer](../../../crates/desktop/src/composer.rs), list rows and scrolling behaviour with separate history anchors. Replace Members while wide. Switch to focused navigation at the PRD threshold, preserving the call panel. Route uploads, typing, late acknowledgements and retry to the originating draft.
- Watch only the open thread. Switch or clear the watch on navigation and reconnect before refreshing. Coalesce visible read reports. Keep bounded list and reply windows, restoring the visible root and offset across refreshes without retaining old pages.
- Match the access generation before restoring either composer, uploads or previews. Use the [submission states](../architecture.md#uncertain-sends-can-only-check-status) for pending replies. Bind keyboard submission to the visible action. A late acknowledgement cannot clear newer draft text.
- Add the new shared states to the [component library](../../../crates/desktop/src/library.rs). Use [Dusk Quiet](../../theme.md) tokens and controls. Test the marker under zoom, reduced motion and keyboard navigation.

## Exit checks

- [ ] Exercise channel, pair and group. Start from a message, then from a buried unread. Check one send destination, one live summary change, filter restoration and no implicit main read. Escape closes a picker before leaving the thread.
- [ ] Resize across 800 logical pixels **after** navigation at 100% and 150% zoom. Verify long names, narrow action labels, focus, member rail restoration, uploaded files and an active call. Capture both layouts.
- [ ] Lose an acknowledgement, reconnect and press Enter on **Check status**. Verify no send, including after expiry. **Send as new** needs refreshed history and explicit confirmation. A write block permits lookup only. Test **Retry** after a known failure and check focus recovery.
- [ ] Repeat slice 3’s offline revoke and regrant with both composers parked. No stale thumbnail, draft, pending upload or old reply returns. A reader who kept access through a second role keeps both drafts.
- [ ] Page beyond the cache, move a later thread to the top remotely and switch threads mid-load. Confirm stable scroll, correct Unread membership, draft recovery and no stale typing. Repeated visits must not grow the number of retained pages.

Next: [cross-client verification](06-preview.md) once [iOS](05-ios.md) also passes.
