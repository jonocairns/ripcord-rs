# Windows capture: what to measure

1080p60 and 1440p30 are **targets**, not measured Windows results. The Windows CI job exercises the real encoder, network path and decoder. It substitutes synthetic devices for Windows Graphics Capture (WGC), the webcam and Windows audio capture.

## What encodes the frames

Ripcord takes BGRA frames from a two-frame WGC pool, paces before conversion, copies the newest texture to a reusable D3D11 staging texture and maps it for CPU access. libyuv converts to I420; larger inputs are scaled down after conversion. The map can wait for the GPU. At native preset size the BGRA readback alone is about 498 MB/s at 1080p60 or 442 MB/s at 1440p30, before padding, conversion and encoding. A 4K monitor costs more because readback happens at source size.

Windows packages, CI and Preview use [cargo-windows.ps1](../scripts/cargo-windows.ps1). **Plain `cargo build` remains software-only on Windows.** The [stock encoder factory](https://github.com/livekit/rust-sdks/blob/505e01afc625ccc18dd49ed6542d7afb8e74c772/webrtc-sys/src/video_encoder_factory.cpp) in LiveKit 0.13.0 / libwebrtc 0.5.0 / webrtc-sys 0.4.0 lacks a Windows hardware encoder. The wrapper checks the locked crate and patch, stages a verified copy under the Cargo target directory, and checks that Cargo selected it via `paths`. It needs Git, Windows tar and the standard crates.io cache. No registry edits, fork or lockfile change.

Only screen shares request `Hardware`. The SDK may start in software before its sender selector switches. For H.264 packetization mode 1, the patched factory pairs a hardware Media Foundation transform with OpenH264 using WebRTC's software fallback wrapper. It tries the adapter with most dedicated video memory first. Missing MF, failed setup, encode errors or a 500 ms wait for an input credit or output fall back on the same sender. The pump collects each frame before returning, including the last update on a static screen. A driver blocked inside a synchronous call cannot be timed out this way. Camera stays on `Auto`; SDP, viewers, audio and permissions are unchanged.

The asynchronous encoder polls with its own high-resolution waitable timer. A normal `Sleep(1)` can take 15.6 ms when Windows ignores timer-resolution requests, limiting a 120 fps stream to about 64 fps. To check this, compare 1080p60 and 1080p120 in a synthetic test process with and without `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION`. Do not change system timer settings.

This still converts I420 to NV12 in system memory. Compare `source`, `encoded` and `sent` with the logged `encoder` and actual decoded frames, not D3D11 activity. High presets can require H.264 levels above the default SDP level; check real receivers, including late joiners, before assuming compatibility.

### Maintaining the Windows overlay

The wrapper restages an absent or completely file-empty overlay, including directories left behind by `rust-cache`. Any nonempty tree must match the full pinned hash. Extraction uses System32's `tar.exe` even if Git's tar comes first on `PATH`.

The [encoder sources](../crates/desktop/windows-h264) derive from [LiveKit PR #1282](https://github.com/livekit/rust-sdks/pull/1282) at [6f678123](https://github.com/danryu/rust-sdks/commit/6f678123d7b4f195a88c6e6610ff879bb0d0ebab), copyright 2025 LiveKit, Inc., [Apache 2.0](../crates/desktop/windows-h264/LICENSE). Ripcord carries the Windows share spike's adapter, D3D11 and level fixes, plus single-frame output and fallback handling. No decoder or codec advertisement changes. On SDK upgrades, first check whether upstream replaces this overlay. Otherwise review the factory and wrapper contracts, rebase the patch, and update the wrapper's lock, patch and staged-tree hashes after inspecting a fresh extraction. Remove only the named overlay from `target` to restage a corrupt cache.

Run `./scripts/cargo-windows.ps1 test --locked -p ripcord-desktop --lib` and the serial media command from CI. On hardware, check nonzero NVIDIA, AMD or Intel MF output and `OpenH264` on camera. For fault verification use a separate disposable copy of the patched crate, never a production switch: simulate missing MF, no transform, failed configuration, then fail `ProcessInput` or withhold output mid-share. Run `windows_share_keeps_viewer_audio_and_camera` for each and check the same screen SID switches to OpenH264 and keeps decoding.

## What CI catches

From a pushed test branch, run `gh workflow run ci.yml --ref BRANCH -f windows_only=true`. This runs only the Windows checks and never invokes packaging or deployment. Automatic CI selects Windows by changed path. The [manual full regression](../README.md#development) always includes it.

Every Windows job checks all eight saved presets for the correct resolution, frame rate and bitrate. PRs stream 1080p60, 1080p120, 1440p30, 720p30 and 1440p60 to a real receiver. That covers a rate-only switch, all three resolutions and the highest bitrate. Manual runs and Preview stream all eight.

The job uses x64 MSVC on `windows-2025`, the repository's Rust pin and static CRT settings, and the pinned `webrtc-win-x64-release.zip` from SDK tag `webrtc-a6e4448`. It runs the desktop library tests, then starts LiveKit 1.14.0 on loopback for the ignored `media` tests. The tests cover mic controls, share audio, camera, watch, revocation, source failure and reconnect. Full-size samples require fresh decoded frames at each requested resolution and at least half as many loud share-audio chunks as loud mic chunks over the same three seconds. This catches a stalled stream, silent downscale or video starving audio without requiring a VM to sustain 60 or 30 fps. The job logs observed rates; it can't validate capture drivers, game frame times or hardware acceleration.

## Reproduce on a physical PC

1. Use a Windows 11 x64 PC with a current GPU driver, a working microphone, speakers or headphones, and a webcam. Record Windows build, CPU, GPU(s), driver, display resolution/refresh, game settings, power mode and commit. Use two disposable accounts on an isolated Ripcord server and a second machine on wired LAN as receiver. Use no personal windows or credentials in recordings or logs.
2. In an x64 Visual Studio developer shell with the Windows SDK and repo Rust toolchain, build `./scripts/cargo-windows.ps1 build --locked --release -p ripcord-desktop --example voice_bench`. Set `$env:RUST_LOG = 'info,ripcord_desktop::stats=debug'` on both machines. Run the viewer with `--watch` in the same voice channel. Example sender (use an expendable password, which appears on the command line):

   ```powershell
   .\target\release\examples\voice_bench.exe --url $testServer --identity sender --password $testPassword --share-source 'Exact game window title' --preset 1080p60
   ```

   Use `--picker` alone to see the labels; exit and rerun with the exact, unique window or display label. The bench resolves it within that process and refuses missing or ambiguous names. Do not pass a Windows HWND or a numeric token from another run. Audio defaults to off. Add `--share-audio system` or `--share-audio 'game.exe (1234)'` using the current app label without the `App: ` prefix.
3. Play a moving test pattern and distinct tones in two apps. Run each preset on both a window and a monitor large enough for that preset. Check the receiver's resolution, colours, motion and sound. For both pictures, check silence by default, then choose the other app and listen for only its process tree. Close it and check the share stops. File Explorer and Ripcord's launchers must not be audio choices. Only **System audio** should send both tones, excluding Ripcord. Check for echo with speakers and a microphone.

   While sharing a small moving window at 1080p120, repeatedly switch between windowed, fullscreen, restored and maximised. Windows can briefly report fullscreen content on a window-sized texture. Check that the viewer keeps receiving fresh frames at the new size on the same track after each switch. Closing the window should still end the share.

4. Repeat with a reproducible high-motion game replay, first without sharing to establish the game's frame-time baseline, then sharing its borderless window and its monitor separately. Repeat fullscreen if the game supports it; record black frames, freezes, audio loss or capture refusal rather than treating those as passes. Use the same scene, refresh rate and power settings for both presets.
5. For each run discard the first 10 seconds and collect ten minutes of two-second samples. Report sender source/encoded/sent fps, adapter drops, encoder name, quality limitation and target kbps. On the receiver report resolution, mean and minimum fps, number of samples below 54/27 fps (90% of target), and changes in freeze and loss counters. Record the game's median and p95 frame time against baseline, process CPU, private working set and GPU Copy/3D/Video Encode utilization. Check that 20 publish/unpublish cycles leave memory within 30 MB of the start.
6. Switch between two webcams while sending video. Check 720p30 quality, permission denial, unplugging and failed switches. Resize and close the shared window, disconnect the shared display and stop during startup. Confirm the camera light and capture indicators turn off, the remote tracks stop and no other source takes over. Reconnect after an explicit stop and after two minutes offline. Neither should restart capture.

Compare results on the same machine and workload. Sustained source loss points to capture or content cadence; encoded loss with steady source warrants an encoder profile; sent/decoded divergence calls for checking packet loss, freezes and receiver load. A passing hosted run alone does not establish either physical target.
