# 5. Push a thread on iOS

**Requires [3](03-unread.md).** [PRD T1–T6, T8–T14](../PRD.md) · [Unread list](../unread.png) · [Reply](../ios.png) · [Deleted original](../deleted.png)

Take a member from an unread indicator to the exact reply and back with native navigation. Build and test on the project Mac. No new notification permission, APNs payload or entitlements.

## Work

- Extend [ChatDestination](../../../ios/Ripcord/ChatDestination.swift), [navigation](../../../ios/Ripcord/ChannelListView.swift) and [session routing](../../../ios/Ripcord/SessionModel.swift). Keep the underlying chat’s scroll anchor, selection and draft while a list or thread covers it. Remove inaccessible navigation paths before applying delayed events.
- Reuse [ChatView](../../../ios/Ripcord/ChatView.swift), [MessageContent](../../../ios/Ripcord/MessageParts.swift) and [ChatComposer](../../../ios/Ripcord/ChatComposer.swift). Long-press or use VoiceOver to start. Preserve the existing DM shortcut and call controls. Show no tab bar over a pushed chat.
- Watch only the open thread. Stop on background or completed pop, restore before refreshing on return. Coalesce read reports for the frontmost, active, uncovered timeline. Use the shared bounded page window, preserving anchors and drafts. Add examples to the [DEBUG library](../../../ios/Ripcord/ComponentLibrary.swift).
- Before restoring navigation, watches or drafts on foreground, reconcile access generations with the shared client. If backgrounding interrupted the event stream, require a fresh snapshot. Map [submission states](../architecture.md#uncertain-sends-can-only-check-status) to distinct accessible actions.

## Exit checks

- [ ] Use a private channel, a pair and a group. Send the first reply, reopen through a summary and follow an old unread from Messages. Back restores the correct filter or conversation, with no unintended conversation read.
- [ ] Background the app, show a menu or attachment, and receive a reply under the keyboard. Advance only after revealing it. Verify a second device sees the same progress and no badge remains after deletion.
- [ ] Background during a send. On return **Check status** never posts, including after expiry. Require refreshed history and confirmation for **Send as new**. Preserve newer draft text on late success. Repeat slice 3’s offline revoke and regrant. No old navigation, draft, thumbnail or retry flashes on return.
- [ ] Cancel a back swipe, then complete one mid-load. Reorder Unread from desktop while away. Restore the filter and nearest surviving row without duplicates or stale watches. Page past eviction and back without losing the first gap, draft or scroll position. Check retained pages stay bounded.
- [ ] Check large Dynamic Type, both appearances, Increased Contrast, VoiceOver labels, 44-point targets and the call bar on a small phone. Capture the list, an open thread and a failure. Test revoked access during retry and a server without thread support.

Next: [cross-client verification](06-preview.md) once [desktop](04-desktop.md) also passes.
