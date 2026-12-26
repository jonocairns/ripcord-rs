# Ripcord v2.9 feature parity

**Desktop sharing now covers ranks 5–9.** Check audio isolation and playback on real devices before a group game night. A merge does not deliver a build to testers. See [Preview deployments](preview.md) for how releases work.

This compares [Ripcord v2.9.0](https://github.com/jonocairns/ripcord/releases/tag/v2.9.0) with this checkout. The [original inventory](feature-inventory.md) describes v2.8. Ranks stay stable so earlier plans still make sense.

## Before the next Preview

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
| 7 | Pop-out video | Move a stream to another monitor, control its audio and return it to the call without duplicate playback. |
| 8 | Fullscreen video | Fill the screen with one stream and return to the previous layout without stopping it. |
| 9 | Pin a video | Keep one stream large while the other cameras and shares stay visible. |
| 14 | [Stream zoom and pan](c3-desktop-voice.md#watch-several-streams-in-one-call) | Zoom a shared screen up to 5× and drag to read small text. Each viewer controls their own view. |
| 15 | iOS camera sharing | Start a front or rear camera, preview it, flip cameras and stop video without leaving voice. Watch another member’s camera too. |
| 16 | iOS screen sharing | Confirm a ReplayKit broadcast in iOS and Ripcord, share other apps without their audio and stop from either place. Requires the provisioned local broadcast extension. |
| 17 | [iOS voice alerts](self-hosting.md#optional-ios-voice-alerts) | Choose channels per device in **You → Voice alerts**. The first manual join to an empty channel can send a push. Tapping opens the channel without joining. Requires APNs and a provisioned local build. |
| 18 | iOS speaker toggle | Switch between speaker and earpiece from the iPhone call bar, including in listen-only calls. The choice lasts through reconnects. The switch hides on external outputs and devices without an earpiece. |

Update the server before desktop clients for [per-stream viewer sounds](c3-desktop-voice.md#watch-several-streams-in-one-call).

### iOS device checks and signing

The local candidate includes ranks 15–18. **The default project and signed Preview omit the broadcast extension and push capability.** For cross-app sharing and voice alerts, run `ios/build-xcframework.sh --device`, then `xcodegen generate --spec ios/screen.yml`. The [local project](../ios/screen.yml) still needs signing and provisioning. The app and extension need the same App Group. Alerts also require [APNs configuration](self-hosting.md#optional-ios-voice-alerts).

In a call, choose **Share screen**, confirm the iOS broadcast, then choose **Share with this call** in Ripcord. The extension ignores audio and sends no frames until that last tap. A Control Center start alone cannot publish. Switch apps, then stop from iOS or the **Screen live** bar. Check `voice.screen` for permission, capture and publish outcomes. The simulator tests use generated frames, not ReplayKit.

Before shipping camera or screen sharing, test on a physical iPhone with desktop and iOS viewers. Check the separate [camera and screen permissions](../crates/protocol/src/voice.rs), denial, interruption and reconnect. Show when capture is live. Stop capture on leave or permission loss and never restart a stopped share on reconnect. Diagnose a failed start from server logs without capturing media or app names.

For ReplayKit, check these cases on the phone:

- [ ] Wait in the iOS picker, then read the warning in Ripcord. Verify neither viewer receives video before the final tap. Leave the screen still after tapping and check that video starts within eight seconds without scrolling.
- [ ] Switch to a game or video app that plays audio. Check that both viewers see the other app, voice continues without echo, and no app audio reaches the call. If iOS interrupts audio, confirm sharing stops and stays off when audio returns. Record any interruption as a device finding.
- [ ] While another app is visible, stop the broadcast from iOS. Check that both viewers stop receiving frames, Ripcord clears **Screen live**, and returning to the call or reconnecting does not restart sharing.

## Remaining features

This order assumes a small group playing games and watching shares on Windows and macOS, with iOS as a companion. Desktop is the default unless a row names another platform. Move Linux or browser access up if someone needs it to join.

### People need to tune calls to their devices and connection

| Rank | Feature | What changes for the group |
| ---: | --- | --- |
| 10 | Screen resolution and frame rate | Pick a lower-bandwidth option or a different size and rate instead of just 1080p60 or 1440p30. |
| 11 | Microphone test | Hear the selected mic and its processing before joining a call, without transmitting to anyone. |
| 12 | Microphone input level | Adjust what others hear without changing the system input level. |
| 13 | Mic processing controls | Switch echo cancellation, noise suppression and automatic gain control independently. Today only advanced suppression has a switch. |
| 19 | Camera resolution and frame rate | Choose a supported combination instead of the fixed 720p30 preset. |
| 20 | Mirror own camera | Flip the local preview without flipping the outgoing picture. |
| 21 | Channel voice bitrate | Set 64, 96 or 128 kbps and have the mic publisher apply the channel setting. The server already stores it. |
| 22 | Channel discontinuous transmission (DTX) | Apply the stored channel option to reduce audio traffic during silence. |
| 23 | Video codec preference | Choose automatic selection or a supported codec for camera and share. Rust currently requests H.264. |

### Everyday chat and server management still have smaller gaps

| Rank | Feature | What changes for the group |
| ---: | --- | --- |
| 24 | Inline media playback | Play and seek audio and video attachments in chat. Desktop currently downloads them and opens an external player. |
| 25 | Automatic away | Show Away after five minutes of inactivity and restore presence on return, respecting manual status. |
| 26 | Remove one attachment | Delete a file from your sent message without deleting the text or other files. The server already supports this. |
| 27 | Storage controls | Manage uploads, file size, server and user quotas and overflow behaviour from Settings. The [server](../crates/server/src/rpc/media.rs) already enforces limits. |
| 28 | Storage usage | See disk usage and remaining space before uploads start failing. |
| 29 | Invite expiry | Choose an expiry when creating an invite. Keep the one-use, seven-day default. Desktop currently exposes the use limit only. |
| 30 | Member activity for moderators | Review a member's messages, files and links in channels the moderator can see. Exclude DMs and private channels they cannot see. |
| 31 | Visual message formatting | Apply and see rich formatting while composing, alongside Markdown entry. |
| 32 | YouTube playback | Play a linked video inside chat instead of opening the link from a preview card. |
| 33 | X/Twitter embeds | Read a linked post inline where the service permits it. |
| 34 | iOS media diagnostics | Inspect live call and playback state on the phone without exposing private data. |

### Wider distribution changes who can switch

| Rank | Feature | What changes for the group |
| ---: | --- | --- |
| 35 | Public desktop and server releases | Install a verified stable desktop package and matching Docker image without access to [private Preview](preview.md). The [public release requirements](../PRD.md) still apply. |
| 36 | Linux screen and window capture | Start a share on Linux. Today Linux can watch other people's streams. |
| 37 | Linux share audio | Include system or app audio with a Linux share where the audio backend supports it. |
| 38 | Linux global voice shortcuts | Hold push-to-talk or push-to-mute with a game in focus on X11 or Wayland. |
| 39 | Linux webcam capture | Publish a camera from Linux. |

### Reconsider these only if the scope changes

These are ranked for reconsideration, outside the proposed switch and first public release. The [port plan](plan.md) and [security requirements](../PRD.md) explain the trade-offs.

| Rank | Feature | Why it can wait |
| ---: | --- | --- |
| 40 | Windows automatic updates | Manual upgrades are practical for a private group. Stable signed releases come first. |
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
| iOS | Saved sign-in, channel chat, photo uploads, reactions, editing, 2FA setup and Live Activities. Calls support listen-only, the iPhone speaker switch, camera sharing and watching cameras or screens with audio. The [local project](#ios-device-checks-and-signing) adds cross-app screen broadcasts and opt-in voice alerts. |
| Beyond v2.9 | One-to-one and group DMs, blocking, OS credential storage on desktop, sign out everywhere and current-access checks on attachment downloads. |

**Keep the deliberate differences.** Login IP and geolocation history conflict with the privacy requirements. Authenticated downloads replace reliance on copied links and manual channel token rotation. LiveKit replaces the old media transport. Threads, message search and pinned chat messages were absent in v2.9, and IPTV was already inert. None counts as missing parity.

## What to verify before switching

Run these checks alongside the feature work. A passing synthetic call does not establish how a real game, capture driver or headset behaves.

- [ ] On an iPhone, hear both built-in outputs in a normal and a listen-only call. Check mute, deafen and reconnect, then connect and disconnect wired and Bluetooth headsets. Verify the switch follows the actual output and listen-only never opens the mic.
- [ ] On the earpiece, check that the screen blanks at the ear and wakes when moved away. Cover the sensor after switching to speaker or headphones, leaving or signing out. The screen should stay on. Check the leave cue volume and that audio resumes when a peer joins after a phone call interrupts an empty channel.
- [ ] Pass the [OpenTelemetry privacy checks](../PRD.md) on desktop, iOS and server. Diagnose a slow voice join and a refused message from `docker logs ripcord` alone, using at most the authenticated username and channel ID for identity context.
- [ ] Compare v2.9 and the candidate on the same Windows PC, game replay and receiver. Follow the [Windows capture procedure](windows-capture.md) for ten minutes per preset. Check for at least 54 received fps at 1080p60 and 27 at 1440p30, and compare game frame times, CPU, freezes and memory over 20 share cycles.
- [ ] On Windows and macOS, check app-audio isolation with an unrelated sound playing, echo through speakers, short push-to-talk presses with a game focused, device changes and reconnect. Repeat with two simultaneous videos. Pin one, move it to another monitor, enter fullscreen and return. Check that neither sound doubles and deafen silences both voices and shares.
- [ ] Rehearse the switch on a backup copy. Check existing sign-in and 2FA, history, private attachments and voice from another device. The [upgrade guide](self-hosting.md) covers v2.8 data. Old clients cannot connect to the Rust server. Verify trusted HTTPS and the advertised media address before moving the group.

The [Mac measurements](c3-desktop-voice.md) reached 59.97 and 30.00 fps on test content. The [Windows spike](https://github.com/jonocairns/ripcord-rs/pull/2) met both targets on a desktop workload with software encoding. Neither measured the current Windows capture path during gameplay.
