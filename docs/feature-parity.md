# Ripcord v2.9 feature parity

**The port covers 25 items: 23 features and two voice compatibility fixes.** Windows automatic updates need a signed stable release before rollout. Ranks 21 and 22 cover using stored channel settings. Editing them in the app is out of scope.

Before switching the group, [check calls, screen sharing and audio isolation on real devices and rehearse the migration](#what-to-verify-before-switching).

This compares [Ripcord v2.9.0](https://github.com/jonocairns/ripcord/releases/tag/v2.9.0) with this checkout. The [original inventory](feature-inventory.md) describes v2.8. Ranks identify the original items so earlier plans still make sense. The count excludes [14 deferred items](#deferred-features), [five deliberate differences](#deliberate-differences) and the [public release milestone](#public-release-milestone).

## Before the next Preview

Check audio isolation and playback on real devices before a group game night. A merge does not deliver a build to testers. See [Preview deployments](preview.md) for how releases work.

[Voice recovery tests](https://github.com/jonocairns/ripcord-rs/pull/66) cover stalled desktop media, failed LiveKit permission changes and iOS sign-out during a join. Check the reported call problems on real devices too. Verify camera self-view and remote reception separately. On iOS, measure both button response and actual mute and deafen timing, listen for clipped or late cues, and check all four corners of a shared screen at 1× in both orientations.

## Implemented features

| Rank | Feature | What works |
| ---: | --- | --- |
| 1 | [OpenTelemetry diagnostics](https://github.com/jonocairns/ripcord-rs/pull/60) | Follow an action across the client and API in [Docker logs](diagnostics.md#client-and-server-events-in-docker-logs). Check the last successful stage, failure reason and recovery. Missing evidence is inconclusive. |
| 2 | [Desktop mixer](https://github.com/jonocairns/ripcord-rs/pull/61): voice | Set each friend to 0–200% or mute them locally without silencing their share. |
| 3 | Stream volume and mute | Turn a game down or off without changing its owner's voice or stopping the video. |
| 4 | Master output volume | Adjust voices, shares and sound effects together without losing their relative levels. |
| 5 | [Share audio selection](c3-desktop-voice.md#every-share-starts-with-no-audio-selected) | Each share starts with No audio. Choose system audio or a specific app independently of the picture. Quitting the selected audio app ends the share. |
| 6 | Multiple videos and grid | Watch two shares or a camera and a share at once. Stopping one leaves the other playing. |
| 7 | Pop-out video | Move a stream to another monitor, control its audio and return it to the call without duplicate playback. On Windows, [keep a pop-out above other windows](https://github.com/jonocairns/ripcord-rs/pull/81). |
| 8 | Fullscreen video | Fill the screen with one stream and return to the previous layout without stopping it. |
| 9 | Pin a video | Keep one stream large while the other cameras and shares stay visible. |
| 10 | [Screen resolution and frame rate](https://github.com/jonocairns/ripcord-rs/pull/69) | Share at 720p or 1080p at 30, 60 or 120 fps, or 1440p at 30 or 60 fps. Ripcord remembers the last selection. |
| 11 | [Microphone test](c3-desktop-voice.md#test-the-microphone-before-joining) | Hear the selected mic with processing before joining. Playback stays local and stops when you join or leave settings. |
| 13 | Mic processing controls | Switch echo cancellation, noise suppression and automatic gain control independently during a mic test or call. |
| 14 | [Stream zoom and pan](c3-desktop-voice.md#watch-several-streams-in-one-call) | Zoom a shared screen up to 5× and drag to read small text. Each viewer controls their own view. |
| 15 | iOS camera sharing | Start a front or rear camera, preview it, flip cameras and stop video without leaving voice. Watch another member’s camera too. |
| 16 | iOS screen sharing | Confirm a ReplayKit broadcast in iOS and Ripcord, share other apps without their audio and stop from either place. Requires the provisioned local broadcast extension. |
| 17 | [iOS voice alerts](self-hosting.md#optional-ios-notifications) | Choose channels per device in **You → Notifications**. The first manual join to an empty channel can send a push. Tapping opens the channel without joining. |
| 18 | iOS speaker toggle | Switch between speaker and earpiece from the iPhone call bar, including in listen-only calls. The choice lasts through reconnects. The switch hides on external outputs and devices without an earpiece. |
| 20 | [Mirror camera preview](https://github.com/jonocairns/ripcord-rs/pull/87) | Flip your desktop self-view horizontally. Other people still see the original picture. Screen shares stay unchanged. |
| 21 | [Stored channel voice bitrate](https://github.com/jonocairns/ripcord-rs/pull/88) | The desktop mic uses the channel’s saved 64, 96 or 128 kbps Opus target. New channels default to 96 kbps. Packet-loss protection can add traffic beyond that rate. |
| 22 | Stored discontinuous transmission (DTX) | The desktop mic sends fewer packets during silence if the channel has DTX enabled. New channels default to off. Both voice settings apply when the app publishes a new mic track. |
| 25 | [Automatic idle](https://github.com/jonocairns/ripcord-rs/pull/86) | Windows and macOS report idle after five minutes without system input. You appear Idle only when all connections are idle. Manual Away takes precedence. Controller input alone may not reset the timer. |
| 26 | [Remove one attachment](https://github.com/jonocairns/ripcord-rs/pull/85) | Remove a file from your own channel message on desktop without losing text or other files. Ripcord warns you if removing the last file will delete the message. |
| 27 | [Storage controls](https://github.com/jonocairns/ripcord-rs/pull/89) | In desktop Settings, turn uploads on or off and set file size, server and per-user limits. When the server quota fills, refuse uploads or automatically delete the oldest attachments. This also removes messages left with no text or files. |
| 28 | Storage usage | See how much of the server quota stored files use and how much remains. Free disk space is separate. |
| 40 | [Windows automatic updates](windows-updates.md) | Installed stable x64 builds with trusted keys download verified updates and install on quit or **Restart now**. Preview stays manual. |

Update the server before desktop clients for [per-stream viewer sounds](c3-desktop-voice.md#watch-several-streams-in-one-call) and storage usage. Older servers can delete attachments on a text-only send if automatic deletion is enabled and usage exceeds the quota.

### iOS device checks and signing

The local candidate includes ranks 15–18. **Preview supports push but omits the broadcast extension.** The default project omits both. For cross-app sharing and development push, run `ios/build-xcframework.sh --device`, then `xcodegen generate --spec ios/screen.yml`. The [local project](../ios/screen.yml) still needs signing and provisioning. The app and extension need the same App Group. Alerts also require [APNs configuration](self-hosting.md#optional-ios-notifications).

In a call, choose **Share screen**, confirm the iOS broadcast, then choose **Share with this call** in Ripcord. The extension ignores audio and sends no frames until that last tap. A Control Center start alone cannot publish. Switch apps, then stop from iOS or the **Screen live** bar. Check `voice.screen` for permission, capture and publish outcomes. The simulator tests use generated frames, not ReplayKit.

Before shipping camera or screen sharing, test on a physical iPhone with desktop and iOS viewers. Check the separate [camera and screen permissions](../crates/protocol/src/voice.rs), denial, interruption and reconnect. Show when capture is live. Stop capture on leave or permission loss and never restart a stopped share on reconnect. Diagnose a failed start from server logs without capturing media or app names.

For ReplayKit, check these cases on the phone:

- [ ] Wait in the iOS picker, then read the warning in Ripcord. Verify neither viewer receives video before the final tap. Leave the screen still after tapping and check that video starts within eight seconds without scrolling.
- [ ] Switch to a game or video app that plays audio. Check that both viewers see the other app, voice continues without echo, and no app audio reaches the call. If iOS interrupts audio, confirm sharing stops and stays off when audio returns. Record any interruption as a device finding.
- [ ] While another app is visible, stop the broadcast from iOS. Check that both viewers stop receiving frames, Ripcord clears **Screen live**, and returning to the call or reconnecting does not restart sharing.

## Public release milestone

**Public desktop and server releases (rank 35).** Track verified desktop packages and a matching Docker image separately from feature parity. Follow the [public release requirements](../PRD.md#each-distribution-stage-has-its-own-checks) for security checks, upgrade tests, independent review and signing. The group can switch using [private Preview](preview.md).

## Deferred features

Revisit these when the group needs them. The [port plan](plan.md) and [security requirements](../PRD.md) explain the trade-offs.

| Rank | Feature | Why it can wait |
| ---: | --- | --- |
| 19 | Camera resolution and frame rate | Keep 720p30 unless people need better webcam quality. Screen-share quality matters more for games. |
| 24 | Inline media playback | Keep **Save** and **Open** on desktop. Revisit when a native player can block external media references without a fork. Ripcord must also recheck access on play and seek, and stop buffered playback if the viewer loses access. |
| 29 | Invite expiry | One-use, seven-day invites and manual revocation cover the group’s needs. Revisit custom expiry for other invitation workflows. |
| 30 | Member activity for moderators | Revisit for larger, open communities. Limit any view to channels the moderator can see and exclude DMs. |
| 34 | iOS media diagnostics | Add an on-device view only if [centralised diagnostics](diagnostics.md#client-and-server-events-in-docker-logs) leave a real call or playback problem unexplained. |
| 36 | Linux screen and window capture | Linux users can already watch. Add capture when someone needs to share from Linux. |
| 37 | Linux share audio | Tackle system or app audio after Linux screen capture, where the audio backend supports it. |
| 38 | Linux global voice shortcuts | Revisit push-to-talk and push-to-mute on X11 or Wayland when someone games on Linux. |
| 39 | Linux webcam capture | Add camera publishing when someone needs to use a webcam on Linux. |
| 41 | Browser client | Useful for guests, but requires another client to maintain. Everyone switching today needs a native app. |
| 42 | Plugin commands and settings | Revisit when a group relies on a specific plugin. The old JavaScript runtime does not carry over. |
| 43 | Plugin-provided audio and video | Only needed for integrations that inject external streams into calls. |
| 44 | Sentry integration | Consider a dedicated error tracker only if operators need it beyond the required OpenTelemetry traces and logs. |
| 45 | Server self-update | Operators can replace the container. Even v2.9 disabled its built-in updater in Docker. |

## What already works

These capabilities are implemented. Hardware and release checks remain separate from feature coverage.

| Area | In ripcord-rs today |
| --- | --- |
| Accounts and administration | Registration, invites, sign-in, session restore, 2FA and recovery codes, profiles, roles, categories, channels, private overrides, moderation and Owner resets. |
| Channel chat | History, Markdown, edits, deletion, uploads, reactions, custom emoji, mentions, typing, unread counts, reconnect and [link preview cards](../crates/desktop/src/messages.rs). |
| Desktop calls | Join, leave, mute, deafen, listen-only, speaking indicators, reconnect, device selection, call and watcher sounds, and [DPDFNet 8 HR](c3-desktop-voice.md). Windows and macOS also have global voice shortcuts with release delay, cameras and sharing with audio. |
| iOS | Saved sign-in, channel chat, photo uploads, reactions, editing, 2FA setup, Live Activities and [notifications](self-hosting.md#optional-ios-notifications) for DMs, mentions, channel messages and voice. Calls support listen-only, the iPhone speaker switch, camera sharing and watching cameras or screens with audio. The [local project](#ios-device-checks-and-signing) adds cross-app screen broadcasts. |
| [Android](../android/README.md) | Saved sign-in, 2FA, channels, direct and group messages, reactions, editing, attachments and optional [FCM notifications](self-hosting.md#optional-android-notifications). Calls have an ongoing notification, listen-only mode, camera and screen sharing. You can hear a shared screen’s audio, but Android sends video only when sharing your screen. |
| Beyond v2.9 | One-to-one and group DMs, blocking, OS credential storage on desktop, sign out everywhere and current-access checks on attachment downloads. |

## Deliberate differences

| Rank | Feature | What Ripcord does instead |
| ---: | --- | --- |
| 12 | Microphone input level | Leave input level to the OS. Desktop enables automatic gain control by default and offers a [local mic test](c3-desktop-voice.md#test-the-microphone-before-joining). Each listener can adjust your volume in their mixer. |
| 23 | Video codec preference | Keep H.264 for now. If viewers hit compatibility problems, improve automatic selection rather than asking people to choose a codec. |
| 31 | Visual message formatting | Keep Markdown entry. Formatting shortcuts can help without adding a rich-text editor that has to handle pastes, mentions and selections. |
| 32 | YouTube playback | Keep link previews and open videos in the browser. Avoid embedding a web player in the native app. |
| 33 | X/Twitter embeds | Use ordinary links and available previews. Inline posts depend on third-party access that can change. |

Login IP and geolocation history conflict with the privacy requirements. Authenticated downloads replace reliance on copied links and manual channel token rotation. LiveKit replaces the old media transport. Threads, message search and pinned chat messages were absent in v2.9, and IPTV was already inert. None counts as missing parity.

## What to verify before switching

A passing synthetic call does not establish how a real game, capture driver or headset behaves.

- [ ] On an iPhone, hear both built-in outputs in a normal and a listen-only call. Check mute, deafen and reconnect, then connect and disconnect wired and Bluetooth headsets. Verify the switch follows the actual output and listen-only never opens the mic.
- [ ] On the earpiece, check that the screen blanks at the ear and wakes when moved away. Cover the sensor after switching to speaker or headphones, leaving or signing out. The screen should stay on. Check the leave cue volume and that audio resumes when a peer joins after a phone call interrupts an empty channel.
- [ ] Pass the [OpenTelemetry privacy checks](../PRD.md) on desktop, iOS and server. Diagnose a slow voice join and a refused message from `docker logs ripcord` alone, using at most the authenticated username and channel ID for identity context.
- [ ] Compare v2.9 and the candidate on the same Windows PC, game replay and receiver. Follow the [Windows capture procedure](windows-capture.md) for ten minutes per preset. Check for at least 54 received fps at 1080p60 and 27 at 1440p30, and compare game frame times, CPU, freezes and memory over 20 share cycles.
- [ ] On Windows and macOS, check app-audio isolation with an unrelated sound playing, echo through speakers, short push-to-talk presses with a game focused, device changes and reconnect. Repeat with two simultaneous videos. Pin one, move it to another monitor, enter fullscreen and return. Check that neither sound doubles and deafen silences both voices and shares.
- [ ] Rehearse the switch on a backup copy. Check existing sign-in and 2FA, history, private attachments and voice from another device. The [upgrade guide](self-hosting.md) covers v2.8 data. Old clients cannot connect to the Rust server. Verify trusted HTTPS and the advertised media address before moving the group.

The [Mac measurements](c3-desktop-voice.md) reached 59.97 and 30.00 fps on test content. The [Windows spike](https://github.com/jonocairns/ripcord-rs/pull/2) met both targets on a desktop workload with software encoding. Neither measured the current Windows capture path during gameplay.
