# c3: voice in the desktop app

Voice runs in the GPUI desktop app on macOS. Clicking a voice channel joins it with `voice.join`. The app then connects LiveKit through the server's own origin, where `/rtc` proxies signalling. Mic processing runs through libwebrtc's APM. The app also covers mute, deafen, global push-to-talk, speaking rings, device choice, the camera, screen and window share with audio, and watching one share or camera at a time. Each voice channel lists its members with their state. The code is in `crates/desktop/src/voice.rs` (UI and server calls) and `crates/desktop/src/media/` (the LiveKit session, capture, audio and push-to-talk). The rules it follows come from [spike-desktop-media.md](spike-desktop-media.md#what-c3-should-know).

## Bitrates follow v2.8, except the screen-share start cap

The tables are v2.8's `screen` and `camera` tables from `apps/client/src/components/voice-provider/video/video-bitrate-policy.ts`, unchanged. A preset picks the first row whose pixel count is at least its own, then the first column whose frame rate is at least its own. Video is H.264, one layer without simulcast, with `MaintainFramerateAndResolution`.

Screen share, start / max kbps:

| Max pixels | ≤15 fps | ≤30 fps | ≤60 fps | ≤120 fps |
|---|---|---|---|---|
| 1280×720 | 800 / 2,500 | 1,500 / 4,000 | 2,500 / 7,000 | 4,000 / 11,000 |
| 1920×1080 | 1,200 / 4,000 | 2,800 / 8,500 | 4,500 / 14,000 | 7,000 / 22,000 |
| 2560×1440 | 2,000 / 6,500 | 4,500 / 14,000 | 7,000 / 24,000 | 11,000 / 34,000 |
| 3440×1440 | 2,800 / 8,500 | 5,500 / 17,000 | 8,500 / 26,000 | 13,000 / 40,000 |
| 3840×2160 | 3,500 / 11,000 | 7,000 / 28,000 | 9,000 / 35,000 | 16,000 / 52,000 |

Every screen-share start is capped at 4,000 kbps (`SCREEN_START_KBPS_CAP`).

Camera, start / max kbps:

| Max pixels | ≤15 fps | ≤30 fps | ≤60 fps | ≤120 fps |
|---|---|---|---|---|
| 640×360 | 600 / 900 | 900 / 1,400 | 1,400 / 2,200 | 2,200 / 3,500 |
| 1280×720 | 900 / 1,600 | 1,400 / 2,500 | 2,200 / 4,000 | 3,500 / 6,500 |
| 1920×1080 | 1,400 / 2,600 | 2,200 / 4,500 | 3,500 / 7,000 | 5,200 / 10,000 |
| 2560×1440 | 2,200 / 4,500 | 3,200 / 7,000 | 5,000 / 10,000 | 7,500 / 15,000 |

The share picker offers two presets, 1080p60 and 1440p30. Both start at 4,000 kbps and peak at 14,000 kbps. The camera is 720p30, at 1,400 and 2,500 kbps. There is no high-quality option.

**The 4 Mbps start cap is not applied.** livekit 0.13 does not let the app set a start bitrate. It writes `x-google-start-bitrate` itself, in `compute_start_bitrate_kbps` in `livekit/src/rtc_engine/peer_transport.rs`. A screen share starts at 90% of the max, so both presets start at about 12,600 kbps. A camera starts at 90% of the max but no higher than 1,000 kbps, which is below v2.8's 1,400. Send-side bandwidth estimation backs a high start off within a few seconds, so on a weak uplink a share opens with a short burst of loss rather than failing. This should be filed upstream as a way to cap or set the start. If users on weak uplinks report choppy share starts, that one line is the place to patch. The app logs the v2.8 start next to the max when it publishes.

## Other known gaps

- Each unpublish leaves a transceiver in the publisher's peer connection until the room closes (livekit 0.13). The app unpublishes only on a revoke or a preset change, so this rarely grows.
- Capture, the video stage and push-to-talk are macOS-only. See the spike doc's "Unproven on Windows and Linux".

## Tests

`scripts/e2e.sh` runs two desktop voice tests. `tests/flows.rs::join_voice_talk_mute_deafen_share_and_watch` drives the real app against the real server and a `ripcord_e2e::peer::Peer`. `tests/media.rs` drives the media session against a bare livekit-server and covers a revoke. Both use a tone for the mic (`RIPCORD_FAKE_AUDIO=1`) and the synthetic share source, so they run headless.
