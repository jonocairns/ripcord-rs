# Windows capture: what to measure

1080p60 and 1440p30 are **targets**, not measured Windows results. The Windows CI job exercises the real encoder, network path and decoder. It substitutes synthetic devices for Windows Graphics Capture (WGC), the webcam and Windows audio capture.

## What encodes the frames

Ripcord takes BGRA frames from a two-frame WGC pool, paces before conversion, copies the newest texture to a reusable D3D11 staging texture and maps it for CPU access. libyuv converts to I420; larger inputs are scaled down after conversion. The map can wait for the GPU. At native preset size the BGRA readback alone is about 498 MB/s at 1080p60 or 442 MB/s at 1440p30, before padding, conversion and encoding. A 4K monitor costs more because readback happens at source size.

`Cargo.lock` selects LiveKit 0.13.0, libwebrtc 0.5.0 and webrtc-sys 0.4.0. Ripcord requests H.264 without simulcast and leaves the encoder backend at `Auto`. In the pinned [encoder factory](https://github.com/livekit/rust-sdks/blob/505e01afc625ccc18dd49ed6542d7afb8e74c772/webrtc-sys/src/video_encoder_factory.cpp), the software factory supplies OpenH264 when built with H.264. The [build script](https://github.com/livekit/rust-sdks/blob/505e01afc625ccc18dd49ed6542d7afb8e74c772/webrtc-sys/build.rs) enables the CUDA/NVENC sources on Linux only and leaves the Windows VAAPI sources commented out. The factory registers no Windows Media Foundation, Intel Quick Sync or AMD AMF encoder. Installing a GPU driver or setting `LIVEKIT_PREFERRED_HW_ENCODER=nvenc` cannot register an encoder this binary didn't build. Expect software encoding; record the negotiated `encoder` rather than inferring it from D3D11 activity.

If software misses the targets, first compare `source` to `encoded`. For a source bottleneck, profile staging `Map` and compare native-size content with 4K downscaling. For an encoder bottleneck, the SDK also supports pre-encoded publishing: a future experiment could feed a D3D11-compatible Windows hardware H.264 encoder from GPU NV12 textures. That requires an actual encoder, timestamp and keyframe handling, bitrate feedback and software fallback. The existing I420 source does none of this.

## What CI catches

From a pushed test branch, run `gh workflow run ci.yml --ref BRANCH -f windows_only=true`. This runs only the Windows checks and never invokes packaging or deployment. Automatic CI selects Windows by changed path. The [manual full regression](../README.md#development) always includes it.

The job uses x64 MSVC on `windows-2025`, the repository's Rust pin and static CRT settings, and the pinned `webrtc-win-x64-release.zip` from SDK tag `webrtc-a6e4448`. It runs the desktop library tests, then starts LiveKit 1.14.0 on loopback for the ignored `media` tests. The tests cover mic controls, share audio, camera, watch, revocation, source failure and reconnect. Full-size samples require fresh decoded frames at each requested resolution and at least half as many loud share-audio chunks as loud mic chunks over the same three seconds. This catches a stalled stream, silent downscale or video starving audio without requiring a VM to sustain 60 or 30 fps. The job logs observed rates; it can't validate capture drivers, game frame times or hardware acceleration.

## Reproduce on a physical PC

1. Use a Windows 11 x64 PC with a current GPU driver, a working microphone, speakers or headphones, and a webcam. Record Windows build, CPU, GPU(s), driver, display resolution/refresh, game settings, power mode and commit. Use two disposable accounts on an isolated Ripcord server and a second machine on wired LAN as receiver. Use no personal windows or credentials in recordings or logs.
2. In an x64 Visual Studio developer shell with the Windows SDK and repo Rust toolchain, build `cargo build --locked --release -p ripcord-desktop --example voice_bench`. Set `$env:RUST_LOG = 'info,ripcord_desktop::stats=debug'` on both machines. Run the viewer with `--watch` in the same voice channel. Example sender (use an expendable password, which appears on the command line):

   ```powershell
   .\target\release\examples\voice_bench.exe --url $testServer --identity sender --password $testPassword --share-source 'Exact game window title' --preset 1080p60
   ```

   Use `--picker` alone to see the labels; exit and rerun with the exact, unique window or display label. The bench resolves it within that process and refuses missing or ambiguous names. Do not pass a Windows HWND or a numeric token from another run.
3. First play a moving test pattern with a distinct tone. Run each preset on both a window and a monitor large enough for that preset. Check the receiver's resolution, colours, motion and sound. Play unrelated audio in a second process: a window share should carry only the selected process tree, a display share the system mix excluding Ripcord. Share File Explorer and the launcher that started Ripcord. Both should show “video only” and send no sound. Check for echo with speakers and a microphone.
4. Repeat with a reproducible high-motion game replay, first without sharing to establish the game's frame-time baseline, then sharing its borderless window and its monitor separately. Repeat fullscreen if the game supports it; record black frames, freezes, audio loss or capture refusal rather than treating those as passes. Use the same scene, refresh rate and power settings for both presets.
5. For each run discard the first 10 seconds and collect ten minutes of two-second samples. Report sender source/encoded/sent fps, adapter drops, encoder name, quality limitation and target kbps. On the receiver report resolution, mean and minimum fps, number of samples below 54/27 fps (90% of target), and changes in freeze and loss counters. Record the game's median and p95 frame time against baseline, process CPU, private working set and GPU Copy/3D/Video Encode utilization. Check that 20 publish/unpublish cycles leave memory within 30 MB of the start.
6. Switch between two webcams while sending video. Check 720p30 quality, permission denial, unplugging and failed switches. Resize and close the shared window, disconnect the shared display and stop during startup. Confirm the camera light and capture indicators turn off, the remote tracks stop and no other source takes over. Reconnect after an explicit stop and after two minutes offline. Neither should restart capture.

Compare results on the same machine and workload. Sustained source loss points to capture or content cadence; encoded loss with steady source warrants an encoder profile; sent/decoded divergence calls for checking packet loss, freezes and receiver load. A passing hosted run alone does not establish either physical target.
