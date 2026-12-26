# Voice state machines

**Five parts of voice are state machines that no type declares.** Their state is spread over flags, options and counters, so nothing stops a change from creating a combination nobody planned for. This page names the states, lists the rules that must hold, and says what we will do about each one.

The state names are ours; the code doesn't use them yet. Update a section when its transitions change, and delete it once a type in the code says the same thing.

| Machine | Plan |
| --- | --- |
| [iOS voice call](#ios-voice-call) | First. Reproduce the stalls below in tests, fix them, then replace the flags with a seat state and a media state. |
| [Desktop voice call](#desktop-voice-call) | Second. Use the same state names as iOS, then restore a lost LiveKit room. |
| [Server media enforcement](#server-media-enforcement) | Keep the code. Make it an enum when we next change revocation. |
| [Desktop media room](#desktop-media-room) | Keep the code. Look again after the desktop voice call is done. |
| [Desktop camera and screen share](#desktop-camera-and-screen-share) | Keep the code. Make it an enum when we next change sharing. |

The apps have smaller implicit machines too, such as drafts, message history and two-factor setup. Leave those alone until a bug or feature takes us there.

## Rules for both voice calls

A call depends on two connections that fail separately: Ripcord, which holds the seat, and LiveKit, which carries the media. Model them as two values under one call ID. A call is healthy only when the seat is held on the current Ripcord connection and the media is connected.

1. After every wait, check that the call ID is unchanged before touching the call. Leaving and rejoining the same channel makes a new call. One call can also replace its room, so a room callback must check that its room is still the current one.
2. A call that holds a seat but has no working room must have a retry under way, be waiting for Ripcord to reconnect, or end. It must never sit idle.
3. An event ignored during a restore must be checked again when the restore finishes, including the reason a room ended.
4. Record which Ripcord connection (`generation`) the seat was requested on. Connecting a LiveKit room doesn't renew the seat, so it must not change that record.
5. After a reconnect, a missing seat doesn't mean "removed" until the seat has been confirmed on that connection. A fresh snapshot can arrive before the restore takes the seat back. iOS confirms by seeing the seat in a snapshot; the desktop also counts a successful restore.

Leaving, signing out or being removed can end a call from any state below.

## iOS voice call

Code: [`VoiceModel.swift`](../ios/Ripcord/VoiceModel.swift)

| Seat | How the code shows it | Leaves when |
| --- | --- | --- |
| Idle | `channelId` and `joiningChannel` are nil | The user joins |
| Joining | `joiningChannel` is set | The microphone is applied, or the join fails |
| Held | `channelId` is set, `restoring` is false, the client is connected and `generation` matches the client's | Ripcord drops, or the media needs a restore |
| Waiting for Ripcord | `channelId` is set, `restoring` is false, and the client isn't connected or `generation` doesn't match | Ripcord reconnects and a restore starts |
| Restoring | `restoring` is true | The attempt finishes. If Ripcord dropped meanwhile, the call waits for it |

| Media | How the code shows it |
| --- | --- |
| None | `room` is nil |
| Connecting | `room` is set and LiveKit is connecting |
| Connected | `room` is set and LiveKit is connected |
| Reconnecting | `room` is set and LiveKit is reconnecting by itself |
| Disconnected, reason pending | `room` is set and LiveKit is disconnected, but `roomDisconnected` hasn't run yet |

In the last state, wait for the reason before replacing the room. `roomDisconnected` ignores a room that has already been replaced, so replacing it early can hide a removal or a move to another device. Today `recover()` can do that.

Joining overlaps the other seat states. `connect` sets `channelId` before it applies the microphone, so a restore can start while `joiningChannel` is still set.

**The code breaks rules 3 and 4, so a call can stall or end by mistake.** We found this by reading the code and haven't reproduced it. There are three cases:

- **LiveKit disconnects while `recover()` is applying the microphone.** `roomDisconnected` discards the room and expects the restore to replace it, but the restore is already past that point. The call has a seat and no room until the client's state next changes. A removal or a move to another device still ends the call correctly.
- **Ripcord reconnects while the replacement room is connecting.** `connectionChanged` returns early because `restoring` is true, so nobody takes the seat back on the new connection. A later change to the client's state starts a recovery, unless that change is the seat going away.
- **Ripcord reconnects after the seat request succeeds but before `connect` stores `generation`.** `connect` stores the new generation although the seat was requested on the old one. The two now match, so later checks see nothing wrong.

In the last two cases the server can free the seat 60 seconds after it notices the old connection dropped. If iOS saw the seat listed on the new connection and then sees it go, it ends the call with "You were removed from voice."

**Plan:**

1. Write a failing test for each case in `VoiceLifetimeTests`, with no unrelated state change that would hide the stall. `beforeMicEnable` can hold the first case, if the microphone still needs opening, and `beforeResumingJoin(.connected)` the second. The third needs a new hook between the restore request and `connect`.
2. Record the generation before each join or restore request, and stop `connect` from changing it. After `recover()` clears `restoring`, check the same call again. End it if the seat was removed, and wait if Ripcord is down. Schedule one restore if a newer generation still needs its seat request, or if a disconnect left the call without a room. Check again when that restore starts. Don't retry just because LiveKit is still reconnecting, or the restores will loop.
3. Replace `channelId`, `joiningChannel`, `room`, `restoring` and the `generation = 0` marker with a seat enum and a media enum.

Keep the other reasons a restore starts: a microphone that failed to republish, and a revoked source while LiveKit is reconnecting. A restore also stops the user's screen share.

## Desktop voice call

Code: [`voice.rs`](../crates/desktop/src/voice.rs)

| Seat | How the code shows it | Leaves when |
| --- | --- | --- |
| Idle | `channel_id` is `None` | The user joins |
| Joining | `joining` is true and `session` is `None` | LiveKit connects, or the join fails |
| Held | `session` is set, `joining` is false, the client is connected and `generation` matches the client's | Ripcord drops, or the media needs a restore |
| Waiting for Ripcord | `session` is set, `joining` is false, and the client isn't connected or `generation` doesn't match | The client's `generation` changes and a restore starts |
| Restoring | `joining` is true and `session` is set | The attempt finishes. If Ripcord dropped or reconnected meanwhile, the call waits or restores again |

The media states are in [Desktop media room](#desktop-media-room). `joining` covers both a first join and a restore, so code that reads it must also look at `session`.

`reconnected` follows most of rule 3: it compares generations when it finishes, then calls `session_changed` to pick up a room that has ended. It can still lose the reason. If the room ends during a restore, `session_changed` skips it because `joining` is true, and `replace_room` then clears `ended`. The worker can also start a replacement before it reads the old room's end event, and then drops that event unread. A removal or a move to another device can be missed either way.

**A first join breaks rule 4.** `connect_media` and `attach` read the generation after the `VoiceJoin` reply, not before the request. If Ripcord reconnects before the app handles that reply, the generations match although the seat was requested on the old connection. The gap is short, but the refactor must not keep it.

**The desktop should restore a lost LiveKit room, as iOS does.** If LiveKit gives up while Ripcord is connected and the seat is still held, iOS restores the call. Today the desktop does that only when LiveKit was already reconnecting and ended with `JoinFailure`; otherwise it leaves.

When we change it:

- End the call if LiveKit says the user was removed or joined from another device. Keep that reason if it arrives during a restore, even if its event is still queued when the replacement starts. Don't confuse it with our own closing of the old room.
- If Ripcord has also dropped, let its reconnect start the restore.
- Handle each room end once. If the replacement room fails and Ripcord is still on the same connection, end the call. If Ripcord has reconnected since, restore on the new connection instead, as `reconnected` does now.

**Plan:** split `joining` into separate joining and restoring states, and hold the session inside the states that have one. Record the generation before `VoiceJoin`, and restore the seat if it has changed by the time the room connects. Then change the restore behaviour separately, with tests for a LiveKit timeout, a failed replacement, and a removal both before and after the worker records `ended`.

## Server media enforcement

Code: `MediaSession`, `enforce`, `reconcile` and `proxy` in [`voice/livekit.rs`](../crates/server/src/voice/livekit.rs)

There is one record for each user in each voice channel. It tracks what LiveKit might still let that user publish.

| State | How the code shows it | Leaves when |
| --- | --- | --- |
| No record | No entry in `sessions` | The user's media connects |
| Settled | `pending` and `revoke_by` are `None` | Permissions change, or the seat ends |
| Updating | `pending` holds a grant, `revoke_by` is `None` and `displacing` is false | LiveKit confirms the write, or a newer grant takes a source away |
| Revoking | `revoke_by` is set and `displacing` is false | LiveKit confirms, a full regrant arrives, or 8 seconds pass and the next attempt displaces |
| Displacing | `displacing` is true, whatever `revoke_by` says | A stand-in connection has pushed the user's media out, or that fails |

A removal is a revocation with `None` as its grant. It ends by deleting the record.

`cutoff_failed` is a separate flag, not a state. It is set when a displacement fails and the revocation still stands, stays set during retries, and clears when LiveKit confirms or a full regrant arrives.

Rules:

1. The revocation deadline is set once. Repeated restores and partial regrants can't extend it.
2. A later grant can't cancel a removal. The user can take a new seat at once, but its media waits for the old media to go.
3. While a session is revoking or displacing, the proxy holds new signalling for that user in that channel. It refuses the connection if the session is still blocked after 5 seconds.
4. `possible` shrinks only when LiveKit confirms a write or the proxy admits a new connection. A failed request may still have taken effect.
5. Only one `reconcile` task runs for each record. Each attempt starts from the newest grant, but a request already sent can finish after that grant changes.
6. A full regrant can't stop a displacement that has started. If it succeeds, the record goes, along with the seat that media was admitted for. A newer seat stays.
7. While `cutoff_failed` is set in one channel, the proxy refuses new signalling for that user in any other channel. It checks when the request arrives, so it doesn't stop a connection already being set up.

The test `only_outstanding_revocations_can_displace_admitted_media` covers rules 1 and 2. It doesn't cover a grant that arrives during a displacement.

## Desktop media room

Code: `Worker` in [`media/mod.rs`](../crates/desktop/src/media/mod.rs)

| State | How the code shows it | Leaves when |
| --- | --- | --- |
| Live | `paused` is false and LiveKit is connected | LiveKit drops, or a restore needs a new room |
| Reconnecting | `paused` is false, the snapshot's `reconnecting` is true and `ended` isn't set | LiveKit recovers or gives up |
| Ended | `paused` is false and the snapshot's `ended` is set. `reconnecting` stays true if LiveKit was reconnecting, and `Voice` relies on that | `Voice` restores or leaves |
| Replacing | `paused` is true and `replacement` has a task | The new room connects or fails |
| Replacement finished | `paused` is true and `replacement` is empty | `Voice` sends `Resume` if it worked. If it failed, `Voice` leaves, or restores again if Ripcord has reconnected since |

`signalling_lost` is separate and can be true in any of these states. It means Ripcord is down, and the media keeps running.

Rules:

1. While `paused` is true, the microphone, camera and screen send nothing, and new shares are refused. Only `Resume` clears it, after `Voice` has checked that the call is still current.
2. A replacement disables the old camera and screen tracks locally and publishes the new ones muted. It must not signal a mute on the old tracks, because iOS viewers take that as the end of the share.
3. Mute, stop and leave still work while a replacement room is connecting.
4. Events from the old room are ignored during a replacement.
5. Every reconnect or replacement changes `mic_epoch`. A push-to-talk key held from before can't open the new microphone.

## Desktop camera and screen share

Code: `Session::send` and `Video` in [`media/mod.rs`](../crates/desktop/src/media/mod.rs), and `Sink` and `CaptureWindow` in [`media/capture.rs`](../crates/desktop/src/media/capture.rs)

The camera and the screen share each have their own copy of this machine.

| State | How the code shows it | Leaves when |
| --- | --- | --- |
| Unpublished | The slot is `None` | The user starts it |
| Published, idle | The slot is set, `capture` is `None` and the track is muted | The user starts it again, permission is revoked, or the room is replaced |
| Capturing | `capture` is set and its sink is active | The user stops, the source ends, the call is offline too long, permission is revoked, or LiveKit fails to republish the track |
| Stop requested | `capture` is set and its `stop` signal has fired | The worker stops the capture and goes back to idle |
| Source ended | `capture` is set and `sink.ended` is true | The worker handles the end and goes back to idle |
| Expired | The sink's window has run out after 2 minutes offline | The worker unpublishes it |

The last three can be true at once. Any one of them stops delivery, so an enum must not drop the others.

Rules:

1. Pressing Stop cuts off frames and audio at once, even while the worker is busy. `Session::send` fires the `stop` signal before it queues the command, and each later start gets a new signal. An enum owned only by the worker would lose this.
2. Recovery never opens a window, display or camera. The same ID may now point at something else, so only the user can start a capture.
3. The 2-minute window renews only while Ripcord and LiveKit are both connected. Time asleep counts as offline.
4. A late "ended" message from an old capture must not stop the one that replaced it.
5. Stopping mutes the track and keeps it published. Revoking permission, changing the preset or failing to republish unpublishes it.
