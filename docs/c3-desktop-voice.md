# c3: voice in the desktop app

Clicking a voice channel in the GPUI desktop app joins it with `voice.join`. The app then connects LiveKit through the server's own origin, where `/rtc` proxies signalling. Mic processing runs through libwebrtc's audio processing module (APM). The code is in `crates/desktop/src/voice.rs` (UI and server calls) and `crates/desktop/src/media/` (the LiveKit session, capture, audio and global shortcuts).

## Global shortcuts temporarily override the mic toggle

On Windows and macOS, open **Voice & video → Global shortcuts**. Click **Set shortcut** or an existing binding and press the keys. Escape cancels recording. **Save shortcuts** applies both bindings and the release delay together, so you can swap keys before saving.

Both shortcuts start off. Hold push-to-talk to speak while muted, or hold push-to-mute to silence an open mic. Mute wins if both are down. Neither shortcut overrides deafen or channel permissions. Talk requires an exact combination to start, so binding V won't open the mic when you paste with Ctrl+V. Pressing Shift to sprint during a hold won't release it. After reconnecting, press talk again.

Drag **Release delay** or enter a whole number from 0 to 2000 ms. Both shortcuts stay active for that long after release. The default is 20 ms. If advanced noise suppression cuts off the end of a word, try a longer delay. This also keeps the mic open longer after you release push-to-talk.

## Test the microphone before joining

In **Settings → Voice & video**, select a microphone and speakers, then choose **Test mic**. Use headphones to avoid feedback. Ripcord plays the processed mic through the selected output at Master output volume. The test has its own local playback queue (at most 50 ms) and no LiveKit track. Select **Stop test**, leave the page or join a call to stop it. If the selected device disconnects, check the devices and restart the test.

Echo cancellation, noise suppression and automatic gain control start on, including for existing preferences. Change any of them independently during a test or call. High-pass filtering stays on. Turning off noise suppression bypasses both suppressors and remembers the Advanced choice for next time.

## Advanced noise suppression trades CPU and delay for quieter background noise

Voice & video defaults to WebRTC. Advanced noise suppression replaces only the APM's noise suppressor with Electron 2.9's Ceva DPDFNet 8 HR model. If the model cannot load, Ripcord reports the problem and uses WebRTC.

A dedicated worker processes one 10 ms frame at a time and queues at most five. If it drops at least ten frames in each of two consecutive two-second intervals, Ripcord warns the user and switches to WebRTC for the test or call. The saved setting stays on. Changing devices, echo cancellation or gain won't restart Advanced. To retry, toggle Advanced or noise suppression off and on. Ripcord opens the devices before loading the model so a missing device doesn't trigger repeated model loads.

Mute invalidates queued frames and inference in flight. WebRTC still processes the local mic and playback to track the echo path, but no muted frames reach the worker. On unmute Ripcord resets the resampler and model and discards the device buffer that may straddle unmute. Before the first non-silent playback it starts a fresh APM, since priming with silence alone can cause excessive gain. From then on it keeps the trained APM even between speakers. It drains delayed mic samples by processing 50 silent mic frames without publishing them, ending with the last 100 ms of playback as the echo reference. This took a median 3.1 ms on WSL.

In a simulated room with four echo paths starting at 30 ms, five seconds of Flite speech trained the canceller before a one-second mute. The first second back measured −73.0 dBFS of residual echo with WebRTC, close to −73.8 on `defe5344`. Rebuilding the APM on each press left −31.2 dBFS. Feeding silence during mute also lost convergence after longer mutes (−31.1 dBFS after five seconds versus −74.9 with the drain). These are digital loopback measurements, not hardware tests.

When playback resumed 500 ms after a quiet unmute, the next second of residual echo measured −79.3 dBFS (−79.2 on `defe5344`, −73.8 with a fresh APM). The bigger difference was local speech. When the other speaker joined at half playback level, a fresh APM suppressed the local voice to −60.2 dBFS 100–300 ms into the overlap. Keeping the trained APM gave −16.7 dBFS (−16.6 on `defe5344`) and Advanced gave −19.1. With playback already active at unmute, ordinary local speech measured −18.8 and −21.5 dBFS respectively over the first second, with no clipped samples.

[sherpa-onnx's streaming API](https://k2-fsa.github.io/sherpa/onnx/speech-enhancement/dpdfnet.html) handles the 48 kHz model's windowing and reads the initial state from its metadata. Its [static Rust builds](https://github.com/k2-fsa/sherpa-onnx/blob/v2.0.4/rust-api-examples/for-advanced-users.md) include ONNX Runtime and match libwebrtc's Windows `/MT` runtime. Cargo fetches native libraries at build time. The app embeds the model and writes it to a private temporary file only while opening the native session. No first-use download or runtime installation is required. The model hash and licenses are in `assets/voice-filter`.

A WSL run on a Ryzen 7 7800X3D replayed the same 1,213 mono frames through both paths, with silent echo reference. The input was Flite speech with white noise, a 180 Hz hum and short noise bursts, padded with two seconds of noise at each end. These are processing measurements, excluding network and playback, not a listening test.

| Path | One core | p99 per frame | Delay by cross-correlation | Speech interval RMS | Noise-only RMS |
|---|---:|---:|---:|---:|---:|
| WebRTC | 0.92% | 0.13 ms | 19 ms | −12.6 dBFS | −46.0 dBFS |
| Advanced | 39.13% | 4.42 ms | 63 ms | −15.0 dBFS | PCM silence |

### Why Advanced runs on the CPU

Ripcord ships CPU-only sherpa-onnx libraries. We tested the same model directly in ONNX Runtime to see whether a different build would be worthwhile. These numbers measure inference alone, not microphone-to-speaker delay or performance during a game.

| Windows, 10 ms audio frames | Mean time | p99 time | Process CPU time per frame |
|---|---:|---:|---:|
| Ryzen 7 7800X3D, one thread | 4.17 ms | 5.52 ms | 4.17 ms |
| RTX 5080, DirectML | 6.98 ms | 7.49 ms | 4.63 ms |
| Integrated Radeon, DirectML | 6.88 ms | 7.58 ms | 2.66 ms |

After 50 warm-up frames, ONNX Runtime 1.24.4 processed 1,000 frames of synthetic speech and noise at real-time intervals. Both GPUs ran with CPU fallback disabled. All three paths stayed under 10 ms. Only the Radeon saved CPU time, about 15% of one core, and it left less time for other audio work.

On an M4 Pro, Core ML with CPU and GPU enabled preferred the CPU for all 927 operations. It averaged 4.41 ms against 4.21 ms for the CPU provider. Revisit GPU support if a test under game load shows fewer missed audio deadlines or better game frame times.

## Every share starts with No audio selected

The screen picker separates what people see from what they hear. **No audio** leaves the mic alone. **System audio** includes other calls and notifications but excludes Ripcord. An app choice includes its other windows and tabs. Windows uses WASAPI to include that process and its descendants. macOS uses a separate ScreenCaptureKit audio stream when the picture and audio need different filters. A missing or closed app never falls back to system audio.

Before shipping, share a window with another app's sound, then a display with the same sound. Play an unrelated tone throughout. Check that it reaches the viewer only with **System audio**, and that restarting without audio keeps the picture and mic working. Quit the audio app before confirmation and during capture. The first should refuse to start and the second should stop the share.

On macOS, minimize the audio app, hide it or move it to another Space. Check each state both before opening the picker and after selecting the app. Its audio should remain available without adding off-screen windows to the picture list. On Windows, try a UWP app: the frame stays in the picture list, but only its CoreWindow process should appear for audio. A missing or ambiguous owner should leave the frame available for video without offering the shared frame host for sound.

If a minimized Windows app disappears from the audio list, restore it and reopen the picker. Windows can detach the app from its host window when minimized, leaving Ripcord unable to identify whose sound to capture.

## Watch several streams in one call

Select **LIVE** or **CAM** beside a participant to add their screen or camera to the grid. **Stop watching** removes just that video. Stopping a screen also silences its audio without muting the person’s voice or their camera.

Hover over a shared screen to zoom with **−** and **+**, or pinch on a trackpad. In the grid, hold Ctrl (⌘ on Mac) while scrolling to zoom at the pointer. In a pop-out or fullscreen, scroll without a modifier. Drag to pan and click the percentage to fit the whole screen again. Each share keeps its own view as you move it between windows.

For keyboard control, Tab to a zoom button. Use **+** and **−** to zoom, the arrow keys to pan and **0** to reset.

Update the server before the desktop clients if you rely on viewer sounds. Older servers can carry the videos but don’t understand the new per-stream `voice.watchTrack` notifications. The updated server still accepts `voice.watch` from clients that watch one stream at a time.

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

The policy caps the requested screen-share start at 4,000 kbps (`SCREEN_START_KBPS_CAP`).

Camera, start / max kbps:

| Max pixels | ≤15 fps | ≤30 fps | ≤60 fps | ≤120 fps |
|---|---|---|---|---|
| 640×360 | 600 / 900 | 900 / 1,400 | 1,400 / 2,200 | 2,200 / 3,500 |
| 1280×720 | 900 / 1,600 | 1,400 / 2,500 | 2,200 / 4,000 | 3,500 / 6,500 |
| 1920×1080 | 1,400 / 2,600 | 2,200 / 4,500 | 3,500 / 7,000 | 5,200 / 10,000 |
| 2560×1440 | 2,200 / 4,500 | 3,200 / 7,000 | 5,000 / 10,000 | 7,500 / 15,000 |

The share picker starts at **1080p and 60 FPS**. Ripcord remembers the last **Resolution** and **FPS** you select on this computer, even if you cancel. Audio always starts at **No audio**. Choose 30, 60 or 120 FPS at 720p or 1080p. Switching to 1440p keeps 30 or 60 FPS and reduces 120 to 60. For the lowest bandwidth, use 720p at 30 FPS (4,000 kbps ceiling). The camera stays at 720p30, with a 2,500 kbps ceiling.

FPS is a capture target and a LiveKit encoding ceiling. Both macOS and Windows pace the latest available frame at the selected rate. A still screen, display refresh rate, encoder load or network conditions can all reduce the rate viewers receive.

At 120 FPS, Ripcord asks Windows Graphics Capture for a 1 ms minimum update interval before starting capture. Older Windows versions that lack the setting keep their default. ScreenCaptureKit uses a 1/132 s minimum interval at 120 FPS to allow for early refreshes. At 30 and 60 FPS, Windows keeps its default and macOS keeps 1/120 s.

These intervals draw on [Roomler’s Windows tests](https://github.com/gjovanov/roomler-ai/issues/2670), [OBS’s Mac tests](https://github.com/obsproject/obs-studio/pull/11896) and [Ripcord’s lower-rate capture measurements](spike-desktop-media.md). The synthetic 120 FPS tests exercise the encoder and receiver without measuring physical screen capture.

**The 4 Mbps start cap is not applied.** livekit 0.13 does not let the app set a start bitrate. It writes `x-google-start-bitrate` itself, in `compute_start_bitrate_kbps` in `livekit/src/rtc_engine/peer_transport.rs`. Its screen-share hint is 90% of the max, about 3,600 kbps for 720p30 or 12,600 kbps for 1080p60. A camera starts at 90% of the max but no higher than 1,000 kbps, which is below v2.8's 1,400. Send-side bandwidth estimation backs a high start off within a few seconds, so on a weak uplink a share opens with a short burst of loss rather than failing. The app logs the v2.8 start next to the max when it publishes.

## Measured on this Mac

These runs used release builds of the app, driven by `examples/voice_bench.rs` against a local server, with the window at 1280×820 points. The shared content was one window of busy test content: a gradient, a moving 240-pixel box, and 2% of rows refilled with noise every frame. Only that window was captured. The receiver's fps is frames decoded per 2-second window, skipping the first 10 seconds. The sharer logs source frames against encoded frames.

| Run | Receiver | Sharer source → encoded |
|---|---|---|
| 1080p60 share, 3 min | mean 59.97 fps, min 56.5, 0 of 88 windows under 54, 0 freezes, 0 lost | 59.98 → 59.97 fps, 2 adapter drops, limit None, target 11.5 Mbps |
| 1440p30 share, 3 min | mean 30.00 fps, min 29.5, 0 of 83 windows under 27, 0 freezes, 0 lost | 30.00 → 30.00 fps, 0 drops, limit None, target 11.5 Mbps |
| Camera, 720p30 from a Logitech StreamCam | mean 29.81 fps, min 29.0 | 29.93 → 29.80 fps |

The footprint figures come from `footprint -p`, the app plus its own `VTDecoderXPCService`:

| State | App | With decoder service | Budget |
|---|---|---|---|
| Idle in a text channel, 1 min | 74 MB | none | 150 MB |
| Two-person call watching 1440p30 | 182 MB | 215 MB | none |
| Five-person call watching a 1080p60 share, 2 min | 184.6 MB mean, 185 peak | 215 MB mean, 218 peak | 250 MB |

In the five-person call, three synthetic peers sent tones, the app used the real microphone with its output on the monitor, and the share kept a 59.97 fps mean.

The test content matters. A first version never restored its noise rows, so after a few seconds the whole window was random noise. At the 14 Mbps ceiling, VideoToolbox's frame dropper then encoded only 16 of 60 source frames a second with `limit=None`. Content that noisy is not what screens show, but the stats log will show the same pattern if it happens to users.

## Other known gaps

- Each unpublish leaves a transceiver in the publisher's peer connection until the room closes (livekit 0.13). The app unpublishes only on a revoke or a preset change, so this rarely grows.
- Capture and global shortcuts run on macOS and [Windows](windows-capture.md). The zero-copy video stage is macOS-only; elsewhere watched video is drawn as images. See [c4-desktop-packaging.md](c4-desktop-packaging.md#unproven-on-windows-and-linux).

## Tests

`scripts/e2e.sh` runs the desktop voice flows in `tests/flows.rs` against a real Ripcord server, including shortcut recording, simultaneous holds and interruptions. `tests/media.rs` drives the media session against a bare livekit-server, including switching suppression during a call. Both use a tone for the mic (`RIPCORD_FAKE_AUDIO=1`) and the synthetic share source, so they run headless. Check physical shortcuts with a game in focus and listen for clipped words or echo with real speakers before switching clients.

To repeat a run, start a server, then run `cargo run --release -p ripcord-desktop --example voice_bench -- <flags>`. The flags are listed in the doc comment of `crates/desktop/examples/voice_bench.rs`. Run it once as the sharer with `--share-window <window id>` and once as the viewer with `--watch`, both with `RUST_LOG=info,ripcord_desktop::stats=debug` to get the 2-second stats lines.
