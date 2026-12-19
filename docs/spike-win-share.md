# Spike: Windows screen share with hardware encoding

Status: **route 1 chosen; hardware encoding blocked upstream.** The pipeline works on Windows. The NVIDIA and AMD hardware encoders and the software encoder each hold their target rates on a desktop share, with one exception: the AMD integrated GPU at 1080p60 settles at 30 fps. Hardware encoding needs an unmerged SDK change (see What this means for Ripcord). The gameplay measurement is deferred.

This spike asks whether a Windows share can be hardware-encoded with the Rust SDK, what it costs against the software encoder, and which route to take: libwebrtc's capturer plus the Media Foundation encoder from [livekit/rust-sdks#1282](https://github.com/livekit/rust-sdks/pull/1282) (route 1), or a GPU-resident capture-to-encoder path publishing pre-encoded frames (route 2).

The spike lives in `spikes/win-share`, a standalone crate. `fetch-webrtc-sys.ps1` downloads `webrtc-sys` 0.4.0 from crates.io (checksum-verified) into `vendor/`, which is not committed, and applies `patches/webrtc-sys-0.4.0-mf.patch`. The patch is #1282 ([danryu/rust-sdks@6f678123](https://github.com/danryu/rust-sdks/commit/6f678123)) plus these changes in `src/mf/h264_encoder_impl.cpp`:

- The encoder raises its H.264 level to what the frame size and rate need (1440p30 needs 5.0; WebRTC negotiates 3.1).
- Encoder MFTs are tried in order of their GPU's dedicated memory, so a discrete card goes before the integrated GPU. The adapter is found from the MFT's LUID, or failing that from its vendor ID.
- A D3D11-aware MFT gets a D3D11 device manager on its own adapter before any media type is set. AMD's MFT needs this.
- If an MFT fails to configure, the next one is tried.
- `LK_MF_ENCODER=<text>` restricts the choice to MFTs whose name contains the text. It is for testing only.

## Machine

Windows 11 (build 26300), AMD Ryzen 7 7800X3D (8 cores, 16 threads), NVIDIA GeForce RTX 5080 (driver 32.0.16.1088) plus the CPU's AMD Radeon integrated graphics, one 3840x2160 display. `livekit-server` 1.14.0 `--dev` ran natively on the same machine, and so did the viewer, which decoded through Media Foundation (DXVA). CPU figures are a share of all 16 logical processors.

## Results so far

All runs share display 0, a mostly static desktop, at a 14 Mbps ceiling. That content is light for an encoder, so the CPU figures are a floor, not a gaming figure.

| Run | Encoder | Sent / received fps | Sharer CPU | CPU convert per frame | Gaps over 1 s |
|---|---|---|---|---|---|
| 1080p60, 40 s | OpenH264 (software) | 60.1 / 60.0 | 5.1% | 3.7 ms | 0 |
| 1080p60, 30 s | Media Foundation, NVIDIA | 60.1 / 60.0 | 2.2% | 3.7 ms | 0 |
| 1440p30, 30 s | OpenH264 (software) | 30.0 / 30.0 | 4.5% | 7.6 ms | 0 |
| 1440p30, 30 s | Media Foundation, NVIDIA | 30.0 / 30.0 | 2.3% | 8.7 ms | 0 (one 200 ms freeze counted by WebRTC) |
| 1080p60, 30 s | Media Foundation, AMD iGPU | 60 for 10–25 s, then 30 | 2.6% | 3.4 ms | 0 |
| 1440p30, 30 s | Media Foundation, AMD iGPU | 30.0 / 30.0 | 2.2% | 7.0 ms | 0 |

"CPU convert" is the BGRA-to-I420 conversion and scaling from the 4K capture, done on the CPU for both encoders. The Media Foundation encoder then converts I420 to NV12 on the CPU again. Route 2 would move all of that to the GPU.

### Findings

1. **The SDK's default encoder choice ignores the hardware encoder.** With `video_encoder: Auto`, libwebrtc picked OpenH264 although Media Foundation was available. Publishing with `VideoEncoderBackend::Hardware` selects it. Ripcord's desktop would have to ask for it.
2. **#1282 as published fails on AMD's encoder; the vendored copy fixes it.** On this hybrid machine Windows lists `AMDh264Encoder` (the integrated GPU) first. Its `SetOutputType` fails with `0xC00D6D76` ("The input type is not supported for D3D device"), and the share sends nothing. #1282 never gives the encoder a D3D device; the PR's author tested only Intel and NVIDIA. Three details matter:
   - The device has to be attached before the first `SetOutputType`. After a rejected type, `MFT_MESSAGE_SET_D3D_MANAGER` fails with `E_FAIL`.
   - The device has to be on the AMD adapter. The MFT reports no adapter LUID, so the adapter is found by vendor ID (`VEN_1002`).
   - The MFT still accepts system-memory NV12 samples once the device is set, so no texture upload is needed.

   The NVIDIA MFT works with the device attached too. With the memory ranking, an unfiltered run picks the RTX 5080.
3. **Unpublishing a video track leaks about 54 MB per cycle on Windows**, with either encoder, and with synthetic frames and no capturer at all. Capture alone is flat. This matches the SDK's Windows retention issue ([rust-sdks#1277](https://github.com/livekit/rust-sdks/issues/1277)).
4. **Ripcord's publish-once rule avoids that leak.** Publishing once and muting between shares, as `s3-voice` specifies, stayed flat over 20 five-second shares: within 1 MB from cycle 4 on with the NVIDIA encoder (after a 35 MB warm-up), and within 2 MB throughout with software. The viewer recovered to 60 fps after every unmute.
5. **WebRTC logs a BUNDLE payload-type collision** between two H.264 entries (one advertising level 5.1) when the sender requests the hardware backend. Media still flows; it needs a look before shipping.
6. **The AMD integrated GPU drops to 30 fps at 1080p60 after 10–25 seconds.** Its per-frame encode time doubles from 16.7 to 33 ms, at 14 Mbps and at 8 Mbps alike. At 1440p30 it holds 30 fps. It looks like the iGPU's clocks or driver rather than the wrapper, which keeps up to four frames in flight. This matters only on machines whose sole encoder is an AMD APU. An AMD discrete GPU is untested.
7. **Memory stays flat on both hardware encoders** over 12 mute/unmute cycles with the D3D device attached: within 4 MB after the first cycle.

## Decision

Take route 1: libwebrtc's capturer and the Media Foundation encoder, with the fixes above, publishing with the hardware backend and falling back to OpenH264 when no MFT configures. Even the software encoder costs about 5% of this CPU on a desktop share, so the extra CPU copies route 1 keeps are acceptable. Route 2 (GPU-resident capture to encoder, 3–5 weeks) waits until users report stutter while gaming.

The 10-minute gameplay test is deferred for the same reason. Run it if stutter is reported: receiver mean at least 54 fps at 1080p60 and 27 fps at 1440p30 (the gates in stack-decision.md), no gaps over 1 s, and the game's average frame rate within 10% of its unshared figure.

## What this means for Ripcord

Hardware encoding on Windows is blocked on the SDK. The released `livekit` 0.13 and `webrtc-sys` 0.4.0 have no Media Foundation encoder. #1282 adds one, but it is open and unreviewed, and as published it sends nothing on machines where Windows lists an AMD encoder first. LiveKit gives no date for it.

Windows screen share itself is not blocked:

- The stock SDK's software encoder met the plan's gates on a desktop share at about 5% CPU.
- Publishing once and muting between shares, as Ripcord already does, avoids the SDK's Windows memory leak.
- What stays unknown is the software encoder's cost while a game is running. The deferred gameplay test measures it, and it decides how urgent hardware encoding is.

The ways to get hardware encoding:

1. **Carry the patch.** Fork `livekit/rust-sdks`, put this patch on a branch, and point Ripcord's `webrtc-sys` at a fixed commit with `[patch.crates-io]`. The patch touches only the C++ glue that `webrtc-sys` compiles itself and still links LiveKit's prebuilt libwebrtc, so rebuilding the patched crate and the spike took 30 seconds here. The cost is reapplying the patch at each `livekit` upgrade.
2. **Upstream the fixes** on #1282 or as a follow-up PR, so the fork can go once LiveKit merges it.
3. **Route 2**, a GPU-resident path publishing pre-encoded frames through the SDK's encoded-frame input. It needs no SDK change but costs 3–5 weeks.

Recommended: ship Windows screen share on the software encoder now. Carry the patch (option 1) and turn on the hardware backend once it has run on more machines, upstream the fixes in parallel, and run the gameplay test early, because it decides whether any of this is urgent.

## Still to measure

- **Real gameplay**, as described under Decision.
- **AMD discrete GPU and Intel.** Both need other machines.
- **The BUNDLE collision** in finding 5.

## Running it

Build on Windows (Visual Studio Build Tools and rustup), from `spikes/win-share`:

```powershell
.\fetch-webrtc-sys.ps1   # once: patched webrtc-sys into vendor\
cargo build --release
C:\path\to\livekit-server.exe --dev --bind 127.0.0.1   # LiveKit 1.14.0, Windows build
.\target\release\win-share-spike.exe list                # displays and windows
.\target\release\win-share-spike.exe view --duration 620
```

In a second terminal, share with one encoder at a time:

```powershell
# Hardware. The discrete GPU's encoder is chosen first; LK_MF_ENCODER=AMD forces another.
.\target\release\win-share-spike.exe share --preset 1080p60 --encoder hardware --duration 600

# Software
$env:LK_DISABLE_MF = "1"
.\target\release\win-share-spike.exe share --preset 1080p60 --encoder software --duration 600
```

`--window <text>` shares the first window whose title contains the text instead of a display; a borderless-windowed game works, exclusive fullscreen may not. `--cycles N` runs start/stop cycles, and `SPIKE_CYCLE=capture|publish|mute` picks what is cycled. `RUST_LOG=warn` shows libwebrtc's warnings, including which encoder MFTs were tried. Each mode prints `STATS` lines every 2 s and a `SUMMARY` at the end.
