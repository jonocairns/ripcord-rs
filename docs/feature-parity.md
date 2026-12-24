# Ripcord v2.9 feature parity

**Voice reliability comes next.** The diagnostics and desktop mixer at ranks 1–4 are on `main`. A merge does not deliver a build to testers. See [Preview deployments](preview.md) for how releases work.

This compares [Ripcord v2.9.0](https://github.com/jonocairns/ripcord/releases/tag/v2.9.0) with [ripcord-rs on 24 December 2026](https://github.com/jonocairns/ripcord-rs/commit/225f221a8c331a267b253df55101856165b14de7). The [original inventory](feature-inventory.md) describes v2.8. Ranks stay stable so earlier plans still make sense.

## Before the next Preview

Test these three risks by deliberately delaying or failing an operation. They came from code review and still need reproduction.

1. Stall desktop media work. Mute or release push-to-talk and check that the peer stops receiving microphone audio after any configured release delay.
2. Fail a LiveKit permission update or removal. Verify that the server enforces the new permissions without blocking unrelated calls.
3. Sign out on iOS while joining voice. A late response must not start the microphone or restore the call.

Also check the reported call problems on real devices. Verify camera self-view and remote reception separately. On iOS, measure both button response and actual mute and deafen timing, listen for clipped or late cues, and check all four corners of a shared screen at 1× in both orientations.

## Already on main

| Rank | Feature | What works |
| ---: | --- | --- |
| 1 | [OpenTelemetry diagnostics](https://github.com/jonocairns/ripcord-rs/pull/60) | Follow an action across the client and API in [Docker logs](diagnostics.md#client-and-server-events-in-docker-logs). Check the last successful stage, failure reason and recovery. Missing evidence is inconclusive. |
| 2 | [Desktop mixer](https://github.com/jonocairns/ripcord-rs/pull/61): voice | Set each friend to 0–200% or mute them locally without silencing their share. |
| 3 | Stream volume and mute | Turn a game down or off without changing its owner's voice or stopping the video. |
| 4 | Master output volume | Adjust voices, shares and sound effects together without losing their relative levels. |

## Remaining features

This order assumes a small group playing games and watching shares on Windows and macOS, with iOS as a companion. Desktop is the default unless a row names another platform. **Try a group game night after ranks 5–9 and the checks below.** Move Linux or browser access up if someone needs it to join.

### Choose what to share and how to watch

| Rank | Feature | What changes for the group |
| ---: | --- | --- |
| 5 | Share audio selection | See what others will hear before sharing. Choose no audio, system audio or a specific app independently of the picture. Today a display normally sends system audio and a window sends its app. |
| 6 | Multiple videos and grid | Watch two shares or a camera and a share at once. Stopping one leaves the other playing. |
| 7 | Pop-out video | Move a stream to another monitor, control its audio and return it to the call without duplicate playback. |
| 8 | Fullscreen video | Fill the screen with one stream and return to the previous layout without stopping it. |
| 9 | Pin a video | Keep one stream large while the other cameras and shares stay visible. |

The [share picker](../crates/desktop/src/voice.rs) currently offers a source and two quality presets. Audio selection ranks above more presets because sharing the wrong sound can expose an unrelated conversation.

### People need to tune calls to their devices and connection

| Rank | Feature | What changes for the group |
| ---: | --- | --- |
| 10 | Screen resolution and frame rate | Pick a lower-bandwidth option or a different size and rate instead of just 1080p60 or 1440p30. |
| 11 | Microphone test | Hear the selected mic and its processing before joining a call, without transmitting to anyone. |
| 12 | Microphone input level | Adjust what others hear without changing the system input level. |
| 13 | Mic processing controls | Switch echo cancellation, noise suppression and automatic gain control independently. Today only advanced suppression has a switch. |
| 14 | Stream zoom and pan | Read small text on a shared screen without asking the sender to change resolution. |
| 15 | iOS camera sharing | Turn on the front or rear camera in a call, see a local preview, flip cameras and stop video without leaving voice. Watch another member’s camera on iOS too. |
| 16 | iOS screen sharing | Start an iPhone screen broadcast with explicit system confirmation, show other apps while staying in the call and stop from Ripcord or iOS. |
| 17 | iOS voice alerts | Opt into push notifications when someone joins a chosen channel. A [Live Activity](../ios/Ripcord/VoiceActivity.swift) only tracks a call already joined. |
| 18 | iOS speaker toggle | Switch between speaker and earpiece during a call from the voice controls. |
| 19 | Camera resolution and frame rate | Choose a supported combination instead of the fixed 720p30 preset. |
| 20 | Mirror own camera | Flip the local preview without flipping the outgoing picture. |
| 21 | Channel voice bitrate | Set 64, 96 or 128 kbps and have the mic publisher apply the channel setting. The server already stores it. |
| 22 | Channel discontinuous transmission (DTX) | Apply the stored channel option to reduce audio traffic during silence. |
| 23 | Video codec preference | Choose automatic selection or a supported codec for camera and share. Rust currently requests H.264. |

Ranks 15–16 go beyond the v2.9 iOS proof of concept. Today [iOS can watch a screen share](../ios/Ripcord/VoiceModel.swift). Camera comes first because it stays in the call view. Broadcasting other apps needs a clear warning about notifications and anything else visible on screen.

Before shipping either feature, test on a physical iPhone with desktop and iOS viewers. Check the separate [camera and screen permissions](../crates/protocol/src/voice.rs), denial, interruption and reconnect. Show when capture is live. Stop capture on leave or permission loss and never restart a stopped share on reconnect. Diagnose a failed start from server logs without capturing media or app names.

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
| iOS | Saved sign-in, channel chat, voice, listen-only and watching a share with audio. The Rust-backed app adds photo uploads, reactions, editing, 2FA setup and Live Activities beyond the old proof of concept. |
| Beyond v2.9 | One-to-one and group DMs, blocking, OS credential storage on desktop, sign out everywhere and current-access checks on attachment downloads. |

**Keep the deliberate differences.** Login IP and geolocation history conflict with the privacy requirements. Authenticated downloads replace reliance on copied links and manual channel token rotation. LiveKit replaces the old media transport. Threads, message search and pinned chat messages were absent in v2.9, and IPTV was already inert. None counts as missing parity.

## What to verify before switching

Run these checks alongside the feature work. A passing synthetic call does not establish how a real game, capture driver or headset behaves.

- [ ] Pass the [OpenTelemetry privacy checks](../PRD.md) on desktop, iOS and server. Diagnose a slow voice join and a refused message from `docker logs ripcord` alone, using at most the authenticated username and channel ID for identity context.
- [ ] Compare v2.9 and the candidate on the same Windows PC, game replay and receiver. Follow the [Windows capture procedure](windows-capture.md) for ten minutes per preset. Check for at least 54 received fps at 1080p60 and 27 at 1440p30, and compare game frame times, CPU, freezes and memory over 20 share cycles.
- [ ] On Windows and macOS, check app-audio isolation with an unrelated sound playing, echo through speakers, short push-to-talk presses with a game focused, device changes and reconnect. Repeat with two simultaneous videos once supported. Check that deafen silences both voices and shares.
- [ ] Rehearse the switch on a backup copy. Check existing sign-in and 2FA, history, private attachments and voice from another device. The [upgrade guide](self-hosting.md) covers v2.8 data. Old clients cannot connect to the Rust server. Verify trusted HTTPS and the advertised media address before moving the group.

The [Mac measurements](c3-desktop-voice.md) reached 59.97 and 30.00 fps on test content. The [Windows spike](https://github.com/jonocairns/ripcord-rs/pull/2) met both targets on a desktop workload with software encoding. Neither measured the current Windows capture path during gameplay.
