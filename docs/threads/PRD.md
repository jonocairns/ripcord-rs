# Message threads

**Proposed for Preview.** Someone replies to last Tuesday’s game plan while you’re offline. When you return, you can find the reply without scrolling back a week. Reading today’s chat leaves it unread. Catching up on your phone clears that thread on desktop and leaves every other conversation alone.

This PRD is the source of truth for threads in Ripcord. It proposes an addition to the [original port scope](../plan.md#left-out). The [security and privacy requirements](../../PRD.md) still apply. The [architecture](architecture.md), [implementation slices](#implementation-order) and [mockups](#try-the-flow) describe how to deliver it. Change the behaviour here first if they disagree.

## Try the flow

Open the [interactive mockup](mockups.html) locally in a browser. Try **Unread threads**, open the older plan, write a reply and go back. Switch to a DM or iOS and try the deleted original and failed send examples. Its **Retry** example assumes the connection failed before transmission. For uncertain delivery see [T10](#fail-safely). These are local examples, not screenshots of a shipping build.

![Desktop: the original conversation stays visible while the thread owns the composer](desktop.png)

| Find an older reply | Read and reply on iOS | Keep other replies after deletion |
| --- | --- | --- |
| ![Unread threads in a group DM](unread.png) | ![Thread in a one-to-one DM](ios.png) | ![Thread with the original removed](deleted.png) |

## One conversation owns the audience

**T1 · Start and reply.** Offer **Reply in thread** on a normal top-level post, including a channel attachment with no text. Exclude system rows, unsent drafts and voice activity. The first accepted reply starts the thread. Opening, typing or cancelling creates nothing. Two simultaneous first replies belong to one thread. Every reply points to the original (the *root*); replying inside the thread keeps you there. Never duplicate a reply into main chat.

**T2 · Inherit access.** Anyone who can currently read the conversation can read its threads, including in private text channels. Posting requires both read and normal send access. Reuse Markdown, mentions, emoji, reactions, editing, deletion and rate limits. Keep channel attachment and preview rules. DMs still have no uploads or link fetches. There is no separate audience: a thread in a public channel is public to that channel.

The server checks the current reader on every preview image request, just as it does for attachments. A copied image URL alone grants nothing. This applies to main chat and replies. Losing access removes the thumbnail from the app and stops pending loads. Public avatars and branding keep their existing behaviour.

| Conversation | Who gets an unread thread? | What can change access? |
| --- | --- | --- |
| Text channel | Author of the original, people who have replied, people mentioned in the discussion | Current channel permissions, including moderation and file access |
| One-to-one DM | The other participant, for every reply | Blocking in either direction preserves history but stops new contact, as in the main DM |
| Group DM | Same attention rules as text channels | Current membership. Leaving removes access. A pair block does not change existing groups, even when only two members remain |

Following is automatic and private. It never grants access, adds a member or exposes a follower list. Server Owners gain no special DM powers. In a DM only the author can delete their messages. Apply the existing exceptions for retracting a reaction while blocked.

## Find a reply without losing your place

**T3 · Summaries.** Under a root with replies, show a single action such as **3 replies · 8:42 pm · 1 new**. Count surviving replies, show the latest reply time and omit “new” when caught up or uninvolved. The root stays at its original position. New replies update the summary without scrolling main chat. A reply bumps DM activity like a message; editing, reacting and reading do not. Removing the latest post recalculates activity.

**T4 · Discovery.** In the conversation list, keep the ordinary unread number for main messages. Add a distinct thread glyph with the number of unread **threads** and an accessible label, even if main chat has zero unread. Keep this signal visible on a collapsed DM entry or Messages tab as a separate indicator. Marking the room read cannot clear it.

In the conversation header, **Threads** opens a list scoped to that conversation. When there is activity, show **Unread threads (2)** and open on Unread; otherwise default to All. Keep both filters available. Each row shows the original author and a short excerpt (or “Attachment” / “Message deleted”), latest reply time, reply count and new count. Order by latest surviving reply first. Selecting a row opens the thread even when the root isn’t in loaded history. Preserve the filter on return. Show “You’re caught up” with **All threads** when Unread empties. With no threads, explain “Choose Reply in thread on a message to start one.”

**T5 · Attention.** The original author and valid mentions in the original follow from the first reply. Posting a reply follows from that reply forward. A first mention in a reply includes that reply, never earlier history. Count only incoming replies since following and after the last read position. Sending a reply does not acknowledge earlier ones. Opening a thread, reacting or merely reading does not subscribe you. Edits and reactions never generate new attention. Once someone participates or is mentioned, keep following until the thread disappears or access ends. Remove a deleted reply from counts immediately.

**T6 · Reading.** Open at the first unread reply with a **New replies** divider, otherwise at the latest. Show the original as context, with older and newer pages available. Keep the divider stable for that visit. Advance only through replies actually reached while focused, connected and unobscured. Do not acknowledge a prefetch, background arrival, list preview, covered view, another thread or a jump over unseen replies. If scrolled up, offer **Jump to latest**; if that skips unread replies, offer **Back to unread**. Reopening resumes the first gap. Sync each position across that person’s devices without exposing read receipts to others.

## One composer always has a clear destination

**T7 · Desktop.** Use the existing message actions on hover, focus and context menu. Opening a thread parks the main draft and moves focus into a pane titled **Thread** with the parent name. On a wide window replace the member rail temporarily. Keep main chat visible and scrollable, with **Return to chat** where its composer was. Only **Reply in thread** accepts text. Do not mark main chat read behind the pane. Restore the prior member rail, scroll anchor, draft and invoking control on close. Escape dismisses the innermost menu or picker first, then returns one step. Opening another thread switches the destination without nesting panes.

Use the split when the space after navigation can fit 440 logical pixels of chat plus a 360–440 pixel pane. Otherwise replace chat with the thread. Resize or zoom without losing focus, selection, draft, pending upload or position. Keep call controls accessible. Two live composers risk sending a reply to the whole channel.

**T8 · iOS.** Long-press a post or use its accessibility action to start. Tap a summary to open. Push the list or thread on the existing navigation stack. Back and swipe return to the originating list or conversation. Keep tabs hidden on pushed screens, with active call controls below the composer and above the keyboard. Keep the existing other-DM shortcut distinct from Threads. At large text sizes shorten the toolbar to a labelled icon with its count and wrap row metadata.

Use the [Dusk Quiet guide](../theme.md) and native rows on both clients. Label a summary, for example, “3 replies to Maia, 1 new, last reply 8:42 pm”. Provide visible keyboard focus, non-colour unread cues, 44-point iOS targets and reduced motion. Announce a changed count once without stealing focus. Preserve navigation and composer keys by account, server, conversation and root.

## Fail safely

| Case | Required outcome |
| --- | --- |
| **T9** · Original deleted with replies | Remove the original from main chat and erase its contents, files and preview. Keep **Message deleted** as context in Threads and the open discussion. Existing replies remain readable and can be answered. No link back to deleted content. |
| Last reply removed | Remove the summary and list entry. A surviving original can start again. With no original, close the thread. Removing the last file on an otherwise empty post follows the same rules. Account deletion must not resurrect content or preserve a deleted conversation. |
| Storage full | Uploading a reply must never evict its own destination. If the server cannot make room without doing so, reject the upload before deleting anything, explain the storage limit and keep the draft. |
| **T10** · Loading, offline or rejected | Show loading separately from empty. Keep the draft and offer **Retry** only after a definitive failure or a send known never to have left the device. Never fall back to main chat. While reconnecting, allow drafting but disable send and read acknowledgements. |
| Delivery uncertain | Show “Checking whether your reply was sent…” and check without posting. **Check status** repeats only that check. Show the saved reply once, report a deleted reply without recreating it, or keep waiting for a pending send. If the outcome is unknown, including after 24-hour retention expires, refresh history and show “This reply may already have been sent.” Only **Send as new** after explicit confirmation can create another reply. |
| Write permission lost or pair blocked | Keep readable history and explain why sending is disabled. Recheck pending operations. A missing original before the first reply cannot start a thread. |
| **T11** · Read access lost | Deny further reads, downloads and writes. As soon as the device learns of the loss, dismiss the view, clear cached content, counts, drafts and pending work, and ignore late responses. On reconnect verify uninterrupted access before restoring anything, even with zero unread, no follow and no activity. A revoke and regrant restores history only. A second role preserving read access preserves drafts. Never reveal a hidden root through an error, badge or excerpt. |
| **T12** · Threads unavailable | If the server does not advertise threads, hide thread controls and keep any unsent reply separate from main chat. |

## Threads stay consistent under load

**T13 · Live updates.** A new reply updates the summary for everyone who can read the conversation. Only sessions viewing that thread need its live contents and typing. Only the affected reader’s sessions get their badge and read progress. Watching a thread, following it and reading it are independent. Keep automatic following separate from future explicit follow, mute and unfollow preferences. Preview has no manual controls.

When activity moves a discussion across list pages, preserve the filter and visible position. After refresh, each eligible thread appears once and none go missing. An old response cannot resurrect a deleted reply, overwrite a newer summary or clear another thread’s badge. On reconnect, rebuild from the server even if a device missed every event. Losing access while offline ends following too. Regaining access restores history without reviving old attention.

Each page reflects one consistent point in time, including attachments, reactions, read progress and counts. If deletion races a page load, the deleted content disappears in either delivery order without waiting for another message. Bound incoming events as well as pages. If the client falls behind, restore a fresh snapshot and the authorised open thread before acknowledging further reads. A message arriving during reconnect counts exactly once, in ordinary chat as well as threads. Other devices keep working.

**T14 · Cost of a reply.** Main chat should stay responsive even if almost all recent traffic belongs to one thread. Keep one SQLite server. A reply should touch the changed discussion and its audience, without scanning everyone’s reading history or writing a receipt for every follower. Limit client history to a window around the visible messages. Keep drafts and reading positions when evicting pages.

### Performance targets

These are **proposed Preview acceptance targets**, not measured capacity. [Slice 6](slices/06-preview.md#repeatable-load-test) defines the disk-backed workload and reporting. Measure the 95th percentile (p95) separately for each operation so a fast main timeline cannot hide slow replies.

| Workload or operation | Target |
| --- | --- |
| Registered users / simultaneous WebSocket connections | 1,000 / 250 |
| Messages in a busy conversation, including replies | 1,000,000 |
| Replies under one original | 100,000 |
| Followed threads for a heavy reader | 10,000 |
| Sustained / burst sends across the server | 20 / 100 messages per second |
| Main and reply history query, first and deep pages | p95 < 20 ms |
| Reply transaction, including writer queue | p95 < 50 ms |
| Reconstruct one reader’s unread-thread totals at sign-in | p95 < 100 ms |

Also report time from the first lock request through commit, separate lock and read-pool waits, exact-count refresh cost and frequency, and end-to-end delivery in a quiet DM during simultaneous reconnects. Include a hot thread with a long run of the reader’s own replies. The SQL timings alone cannot establish that unrelated conversations stay responsive.

## Implementation order

Ripcord is pre-release. Design the server, desktop and iOS together for the first release. Preserve existing Preview messages, but do not require support for earlier builds. Each proposed slice includes its acceptance checks.

| Phase | Slice | Depends on | Demonstrable result |
| --- | --- | --- | --- |
| Protect existing chat | [0. Preview images and event queues](slices/00-prerequisites.md) | None | Saved image links require access and a stalled client recovers within bounded memory |
| Prove the model | [1. First reply](slices/01-first-reply.md) | 0 | Two clients exchange replies without changing main history or duplicating an uncertain send |
| Protect history | [2. Message lifecycle](slices/02-lifecycle.md) | 1 | Edits, files, deletion and access changes stay scoped |
| Recover activity | [3. Unread threads](slices/03-unread.md) | 2 | An offline user finds an old reply and reads it on one device |
| Deliver clients | [4. Desktop](slices/04-desktop.md) and [5. iOS](slices/05-ios.md) | 3, parallel | Both clients can start, find and resume threads |
| Verify Preview | [6. Cross-client verification](slices/06-preview.md) | 4 and 5 | Desktop and iOS agree on unread replies, retries and loss of access |

Allow **roughly 5–7 engineer-weeks** for slices 1–6 including the wide layout, All list, read gaps, retry safety and load tests. Size the shared prerequisite separately, then revisit the range after slice 3 using a busy room and two devices.

**Outside this release:** arbitrary nesting, quote replies in the main timeline, cross-posting, named or private subchannels, invites, locking, archival, manual follow/mute, global inbox, search, OS notifications and new DM media capabilities. The [references and trade-offs](architecture.md#references) explain the boundaries.
