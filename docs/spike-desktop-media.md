# Spike 1: native media path on macOS

On macOS, the GPUI client on the `livekit` 0.13 Rust SDK passes every spike 1 check except one. **A real 1080p60 screen share reaches the receiver at 51 to 54 fps, under the 54 fps bar.** The loss happens between ScreenCaptureKit and the encoder on this Mac's 6K 95 Hz display; the encoder, network, and decoder hold 60 fps for 10 minutes when fed directly. Real 1440p30 passes at 29.85 fps. Echo cancellation passes, with residual peaks noted below. Footprint in a five-person call is 231 MB including the system decoder, which is under 250 MB but not clearly under half of Electron's.

The spike lives in `rust/spikes/desktop-media`, a standalone crate with its own `[workspace]`. It was measured on an Apple M4 Pro (12 cores, 48 GB) on macOS 26.6.2, lid closed, driving an LG ULTRAGEAR+ at 6720×3780 pixels (3360×1890 points) and 95 Hz. The server was `livekit-server --dev` 1.14.0 on loopback, and the crates were livekit 0.13.0, libwebrtc 0.5.0, gpui-pre 0.3.16, and cpal 0.16.0. Memory is phys_footprint (`ri_phys_footprint`), with RSS alongside.

| Check | Source | Measured | Result |
|---|---|---|---|
| 1440p30 receiver fps | Synthetic, 10 min | mean 30.02, min 29.0, 0 of 308 windows under 27 | Pass |
| 1080p60 receiver fps | Synthetic, 10 min | mean 59.98, min 46.6, 1 of 307 windows under 54 | Pass |
| 1440p30 receiver fps | ScreenCaptureKit, final code, 2 min | mean 29.85, min 28.0, 0 of 55 windows under 27 | Pass |
| 1080p60 receiver fps | ScreenCaptureKit, best of three configurations, 3.5 min | mean 53.41, min 51.4, 70 of 100 windows under 54 | **Fail** |
| Screen-share audio | ScreenCaptureKit system audio | Received at −21 dBFS RMS throughout | Works |
| Speaker-and-mic echo | Real mic and speakers | APM removes a median 49 dB (62 dB without AGC) of 47–49 dB echo | Pass, with residual peaks |
| Footprint, five-person call watching 1080p | ScreenCaptureKit share | 190 MB mean, 197 MB peak, plus 34 MB in `VTDecoderXPCService` = 231 MB | Pass (< 250 MB), narrowly |
| Footprint, idle in a room | Mic on | 68.6 MB steady (84 MB RSS) | Under the 150 MB idle budget |
| Under half of Electron's memory | Electron 2.8.0 | Electron footprint 249 MB idle in text, 397 MB alone in voice | Not proven (see below) |
| 20 publish/unpublish cycles | ScreenCaptureKit share | Footprint 161.3 → 171.3 MB (+10.0, peak +10.0) | Pass (< 30 MB); slow growth noted |

Synthetic means a timer drawing into pooled full-range NV12 `CVPixelBuffer`s, which feed the same VideoToolbox encoder as ScreenCaptureKit frames. The memory figures here come from runs with the Mac unlocked and the window drawing. Runs taken while the console was locked are listed separately under Memory, because a locked Mac never presents the window, and they read about 120 MB lower.

Screenshots are in `/Users/jono/ripcord-rust/.amp/in/artifacts/`. The real ones were taken with `screencapture -l <window>`. **The real-capture screenshots show the owner's desktop, including part of a Slack window.**

- `spike-media-real-idle.png`: the GUI app idle in a room.
- `spike-media-real-sharing.png`: publishing a real 1080p60 share (`encoder=VideoToolbox`, `limit=None`).
- `spike-media-real-watching-1080p60.png` and `spike-media-real-watching-1440p30.png`: rendering a remote ScreenCaptureKit share of the desktop.
- `spike-media-real-five-person.png`: the five-person call, `participants=5`.
- `spike-media-sharing.png`, `spike-media-watching-1080p60.png`, `spike-media-watching-1440p30.png`: the same with the synthetic source, rendered offscreen with GPUI's `render_to_image`.
- `spike-media-electron-text.png` and `spike-media-electron-voice.png`: the Electron 2.8.0 client used for the comparison.

## What the app does

`desktop-media-spike` joins a room with a token minted from the dev key. It publishes the mic through libwebrtc's audio processing module (APM: echo cancellation, noise suppression, gain control, high-pass). It can share the display with system audio and renders any remote screen share in a GPUI `surface`. Stats are logged every two seconds. Flags in `src/main.rs` select a preset (`--share 1440p30|1080p60`), the synthetic source, headless bots, publish cycles, the echo bot, window placement, and an animated test window.

The layout follows Zed. cpal captures and plays audio on its own thread. Mic chunks of 10 ms go through `AudioProcessingModule::process_stream`, and everything played goes through `process_reverse_stream`. The stream delay comes from cpal's capture and playback timestamps. Remote audio sits in per-track queues mixed in the output callback.

Screen share goes through `src/capture.swift`, compiled to a dylib by `build.rs`. One `SCStream` on the main display delivers full-range NV12 frames at up to 120 Hz. The callback paces them to the preset's rate and passes them straight into `NativeVideoSource` with no copy. The same stream delivers system audio, with the calling process excluded. The audio is converted to 48 kHz mono with the sidecar's `AVAudioConverter` code and published as a `ScreenshareAudio` track. The share publishes H.264 at 8 Mbps max, without simulcast, using `MaintainFramerateAndResolution`. On receive, the decoded `CVPixelBuffer` goes to GPUI's `surface`, which only accepts full-range NV12, the same format VideoToolbox decodes to. Connections use dual peer connections and drop revoked sources (see What c3 should know).

## Receiver fps

Fps is frames decoded per 2-second window, from the receiver's `inbound-rtp` stats (`framesDecoded`), skipping the first 10 seconds. `framesPerSecond` from the same stats agreed. The receiver was always the GUI app rendering the share.

**Synthetic source, 10 minutes each.** At 1080p60: mean 59.98 fps, minimum 46.6 fps, with one window below 54, plus 7 freezes, 0 dropped frames, and 0 lost packets. At 1440p30: mean 30.02 fps, minimum 29.0 fps, with no window below 27, plus 0 freezes and 0 drops. The sender reported `quality_limitation_reason=none` for all 319 samples in both runs. The source draws a static gradient, a 240-pixel moving box, and a strip of changing stripes. The machine was shared with other lanes' builds, with a one-minute load average median of 4.75 and a peak of 33.

**ScreenCaptureKit.** The display showed a GUI window as moving content, either rendering a 60 fps share or redrawing a moving box on every refresh (`--animate`), and `afplay` looped speech for system audio. The sender's encoder never reported a quality limit. Three capture configurations were run:

| Capture configuration | 1080p60 receiver | 1440p30 receiver | ScreenCaptureKit delivery |
|---|---|---|---|
| `minimumFrameInterval = 1/fps` (3.5 min each) | mean 53.41, min 51.4 | mean 28.74, min 28.0 | not logged |
| 1/120 s, paced to the target with a quarter interval of slack (2.5 min) | mean 50.69, min 47.0 | mean 29.72, min 27.5 | 53.2 / 42.0 fps |
| 1/120 s, paced with half an interval of slack, **final code** (2 min) | mean 51.31, min 46.5 | mean 29.85, min 28.0 | 60.0 / 48.2 fps |

At 30p, taking frames faster and pacing them recovers the refreshes that land just short of 33.3 ms. At 60p nothing reached 54 fps. `captureResolution = .nominal`, a quarter of the pixels, made no difference (54.1 against 54.5 fps raw). In the final configuration, ScreenCaptureKit handed over 60 frames a second but the encoder sent about 51. On a 95 Hz display those frames arrive 10.5 or 21 ms apart. **The working hypothesis, untested,** is that libwebrtc's frame-rate limit (`max_framerate = 60`) drops frames that come less than 16.7 ms after the last. Two things to try in c3: stamp frames on an even timeline, or raise `max_framerate` and pace in the capture callback alone. Also rerun on the built-in display and on a 60 Hz display; the cap may be specific to 95 Hz.

## Echo

Speaker-and-mic loopback: the Mac's built-in speakers, with a Logitech StreamCam as the mic about a metre away, in a quiet room. Nobody listened during the test; it was measured instead. The echo bot (`--echo-bot`) publishes a test signal. After 15 seconds of silence, it plays 45 seconds of looped speech (macOS `say`, 48 kHz) or 300 ms white-noise bursts. The app plays the signal through the speakers. With `--publish-raw` it publishes the mic twice: `mic` after the APM and `mic-raw` before it. The bot subscribes to both and records the loudest 100 ms block in each second. Room noise shows up on both tracks and echo only on the raw one, so raw minus processed per second is the echo return loss enhancement (ERLE) the APM adds.

| Run (output volume) | Raw mic: silence → playing | Processed: playing median / p90 / max | ERLE median / p10 |
|---|---|---|---|
| Speech, APM default, 70% | −69.4 → −22.7 dBFS (+46.6 dB echo) | −72.4 / −41.3 / −37.8 | 49.2 / 18.8 dB |
| Speech, APM without AGC, 70% | −72.2 → −23.3 dBFS (+48.9 dB) | −85.4 / −56.9 / −44.2 | 62.1 / 36.8 dB |
| Noise bursts, APM default, 70% | −67.4 → −33.3 dBFS (+34.2 dB) | −69.7 / −41.5 / −18.4 | 36.8 / 7.4 dB |
| Speech, APM default, 31% | −66.9 → −37.8 dBFS (+29.1 dB) | −73.9 / −42.0 / −35.1 | 34.8 / 3.5 dB |

The processed median during playback sits below the processed silence (−72 against −62 dBFS). Most seconds therefore carry no echo above the room. About one second in ten keeps a residual 100 ms peak of −38 to −44 dBFS, against −20 dBFS raw. These peaks come early, while the canceller converges, and in the noise-burst run. AGC lifts the noise floor by about 12 dB and makes the residual louder. Without AGC, the worst second was −44 dBFS. Runs before the stream delay came from cpal's timestamps cancelled noticeably less. A listening test with a person on the far end, and a double-talk case, are still needed before the client ships.

## Memory

RSS is `ri_resident_size` and footprint is `ri_phys_footprint`, both from `proc_pid_rusage` every 2 seconds. Hardware decode runs in Apple's `VTDecoderXPCService`, a separate process, so its footprint is listed too.

**A drawing window costs about 100 MB of GPU memory.** Footprint jumped from 48 to 184 MB in a running receiver at the moment the Mac was unlocked. In a 185 MB receiver, `footprint` counted 99 MB as graphics-owned memory and 33 MB as IOSurfaces: Metal drawables for a 1280×820-point window at 2× scale, plus the decoded frames bound to it. An idle window drops back to 68 MB, but a window showing video keeps it.

Unlocked, with the window drawing (the gate figures):

- **Idle in a room**: the GUI app with the mic through the APM and speakers open, alone, for 70 seconds. Footprint 68.6 MB steady, RSS 84 MB. It spiked to about 165 MB twice, at the first frame and while `screencapture` grabbed the window.
- **Five-person call watching one 1080p share**: the GUI app with mic and speakers, watching a ScreenCaptureKit 1080p60 share from a headless sharer, plus three `lk perf load-test` audio publishers, for 190 seconds. Footprint 190.1 MB mean, 197.1 MB peak; RSS 92.8 MB mean, 101.8 MB peak. Its decoder service held 23 to 34 MB, for **231 MB at peak in total**. The share's audio arrived as well.
- **Watching a share, two-person**: 1080p60 at 183 MB mean footprint, 1440p30 at 182 MB.
- **20 publish/unpublish cycles**: the GUI app published a ScreenCaptureKit 1080p60 share with its screen-share-audio track for 5 seconds, stopped capture, unpublished both, and waited 2 seconds, 20 times. A headless viewer watched. Footprint went from 161.3 MB to 171.3 MB (+10.0 MB), with readings alternating between about 66 and 170 MB as the GPU released and reallocated drawables. **Both series rise about 0.5 MB per cycle, and RSS rises 1.0 MB per cycle (+20 MB)**, so something is kept per share. That passes 20 cycles but would cross 30 MB of footprint at about 60. c3 should find it.

Locked console, window not drawing (from earlier in the spike, synthetic shares):

- Idle in a room: 50.9 MB mean footprint, 87.8 MB RSS.
- Five-person call watching a synthetic 1080p60 share: 53.2 MB mean and 58.9 MB peak footprint, 80.2 MB mean and 93.5 MB peak RSS, plus 27 to 33 MB in the decoder service.
- 20 synthetic cycles: RSS 89.5 → 102.0 MB (+12.5 MB). Footprint wasn't logged per cycle then.

### Electron comparison

The check asks for the Electron client in the same call. That can't be done directly: the old client only talks to the old server and its mediasoup SFU. Instead, the 2.8.0 release ran on this Mac: the server binary `sharkord-macos-arm64` with an empty data dir, and the client `Ripcord-2.8.0-arm64.dmg`. Each had its own home and user-data dir and was driven over the DevTools protocol. Memory is summed over all eight Electron processes.

| Unlocked, window drawing | Footprint | RSS |
|---|---|---|
| Electron 2.8.0, idle in #General Text | 249 MB | 685 MB |
| Electron 2.8.0, alone in General Voice | 397 MB (GPU helper 218 MB) | 712 MB |
| Rust spike, idle in a room with mic | 69 MB | 84 MB |
| Rust spike, five-person call watching 1080p | 197 MB peak (231 MB with decoder service) | 102 MB peak |

Locked, Electron measured 244 MB idle and 283 MB in voice.

**The "under half" check isn't proven.** Half of Electron alone in voice is 198 MB. The Rust app in a full call peaks at 197 MB on its own, but 231 MB with its decoder service. Electron in a five-person call watching a share would sit above 397 MB, because its GPU process would decode and draw the share, so the real ratio is lower than these numbers show. Measuring Electron in that call needs four more mediasoup clients and a sharer on the old server. By idle footprint, Rust uses 28% of Electron's. Trimming GPUI's drawable memory (the ~100 MB above) would settle the call case.

## ScreenCaptureKit and the locked console

Capture needs Screen Recording for the responsible app (here `/Applications/Amp.app`), granted in System Settings → Privacy & Security → Screen & System Audio Recording. It also needs an unlocked console. Locked with the display asleep, `SCShareableContent` returns no displays. Locked with the display awake, a share starts and its audio flows, but no video frames arrive (0 fps for 38 seconds). The Mac re-locked 12 minutes after being unlocked, when the display slept. The real client should notice a share with no frames and tell the user.

## What c3 should know

- **Use dual peer connections** (`RoomOptions::single_peer_connection = false`). The server lane found that the SDK's default single peer connection can send offers with 259 to 1,043 ICE candidates on a host with several interfaces. livekit-server 1.14.0 rejects more than 256 ("remote description exceeds transport limits"), and no subscription connects (rust/spikes/livekit/RESULTS.md). The synthetic, echo, memory, and cycle runs, and the first ScreenCaptureKit fps runs, used the default and connected and subscribed every time. This spike's clients made few renegotiations, which may be why. The final code sets it to false, and the paced fps runs connected with it.
- **Unpublish revoked sources** on `RoomEvent::ParticipantPermissionChanged` for the local participant. LiveKit stops forwarding a revoked source, but the SDK keeps the publication and republishes it on the next full reconnect; one sharer in the server spike ended with seven screen tracks. `src/media.rs` has the handler. It was not exercised here, because the dev tokens never change permissions.
- **Wrap `get_cv_pixel_buffer` in an autorelease pool.** It goes through libwebrtc's Objective-C bridge, which autoreleases, and tokio threads have none. Without the pool, every decoded frame leaked as an IOSurface charged to `VTDecoderXPCService`, which reached 43 GB in four minutes while our RSS looked flat. Always measure the decoder service alongside the app.
- **Set `DegradationPreference::MaintainFramerateAndResolution` for fixed presets.** livekit 0.13 defaults screen shares to `MaintainResolution`, and under system load libwebrtc's CPU overuse detector cut a 1080p60 share to 26 fps for minutes, even with VideoToolbox encoding.
- **Budget for GPU memory.** A drawing window showing video costs about 100 MB of graphics memory. Stopping redraws of hidden video tiles, and keeping the surface no bigger than its view, are the levers.
- **1080p60 real capture lands at 51 to 54 fps on this Mac** (see Receiver fps for the hypothesis and what to try). Test other displays before promising 1080p60.
- **About 1 MB is kept per share cycle.**
- **ScreenCaptureKit system audio works in-process** and reaches subscribers. Per-app capture (`SCContentFilter(including: [app])`) is the sidecar's other mode and was not exercised.

## Unproven on Windows and Linux

Nothing here ran on Windows or Linux. The parts that change there:

- **Windows hardware encode.** The Rust SDK ships no Windows hardware encoder ([livekit/rust-sdks#835](https://github.com/livekit/rust-sdks/issues/835), [#1282](https://github.com/livekit/rust-sdks/issues/1282)). 1440p30 and 1080p60 would run on OpenH264 or libvpx in software, and the CPU overuse behaviour above will bite harder. This is the main risk the spike leaves open: the pass check names "the weakest Windows machine we support".
- **Windows decode and rendering.** GPUI's `surface` element exists only on macOS and iOS. Windows and Linux need decoded frames converted to RGBA and drawn as an image (as Zed does), which adds a copy per frame and changes the memory and CPU picture.
- **Windows capture and app audio.** Capture would use libwebrtc's `DesktopCapturer` (DXGI or WGC), and app audio the sidecar's WASAPI process loopback. Neither was moved in-process or tested. Memory retention on Windows ([#1277](https://github.com/livekit/rust-sdks/issues/1277)) is open upstream.
- **Linux capture.** Wayland needs the xdg-desktop-portal ScreenCast plus PipeWire stream. X11 has `DesktopCapturer`. App audio comes from the sidecar's PulseAudio or PipeWire code. Hardware encode exists only for NVIDIA and VAAPI and is untested.
- **Audio on both.** cpal uses WASAPI on Windows and ALSA or PulseAudio on Linux. Device latencies differ, so the APM stream delay needs checking per platform.
- **Several remote publishers.** The SDK has an open leak with several remote publishers ([#1378](https://github.com/livekit/rust-sdks/issues/1378)). This spike only ever watched one share.

## Reproducing

Run from the worktree root:

```sh
livekit-server --dev --bind 127.0.0.1
CARGO_TARGET_DIR=/Users/jono/.cache/rc-target/desktop nix develop -c \
  cargo +1.100.1 build --release --features screenshot \
  --manifest-path rust/spikes/desktop-media/Cargo.toml
B=/Users/jono/.cache/rc-target/desktop/release/desktop-media-spike

# Receiver fps: sender headless, the GUI app receives. Drop --synthetic for ScreenCaptureKit.
$B --room fps --identity sharer --share 1080p60 --synthetic --no-mic --headless --duration 640 &
$B --room fps --identity viewer --no-mic --duration 625

# Screen content for real capture: a window redrawn every refresh, top left.
$B --room anim --identity content --no-mic --animate --at 0,40

# Echo: the app publishes mic and mic-raw; the bot measures both.
$B --room echo --identity app --publish-raw --headless --duration 66 &
$B --room echo --identity bot --echo-bot --echo-file speech.wav   # 48 kHz mono s16 WAV

# Publish cycles, watched by a viewer.
$B --room cycles --identity viewer --no-mic --headless --duration 205 &
$B --room cycles --identity desktop --share 1080p60 --cycles 20 --duration 195
```

`cargo +1.100.1` is needed because rustup reads `rust-toolchain.toml` from the current directory, not from `--manifest-path`. The `runtime_shaders` feature on `gpui-pre-platform` works around the missing Metal toolchain, matching the chat spike.
