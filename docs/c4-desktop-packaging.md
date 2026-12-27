# c4: packaging the desktop app

The macOS release bundle works: `scripts/desktop-app.sh --dmg` builds Ripcord.app and Ripcord-0.1.0.dmg, and a copy taken out of the dmg chats, joins voice, raises the permission prompts and keeps the input methods working, at 57 MB idle. The desktop crate also builds for Linux, where the arm64 build ran under Xvfb, chatted, joined voice and watched a share. For Windows there are build configs, and a debug build cross-compiles and links from Linux, but it has never run. Signing is ad hoc because this Mac has no Developer ID.

This doc covers how each platform is built and packaged, what was checked where, what a Developer ID would change, and what is still unproven on Windows and Linux.

## macOS: an ad hoc signed Ripcord.app in a dmg

| Command | Result in `$CARGO_TARGET_DIR/<profile>/` |
| --- | --- |
| `scripts/desktop-app.sh` | The dev bundle, `com.ripcord.desktop.dev`, opened with its log in `Ripcord.log` |
| `scripts/desktop-app.sh --release` | The release bundle, `com.ripcord.desktop`, opened |
| `scripts/desktop-app.sh --dmg` | The release bundle and `Ripcord-<version>.dmg`, not opened |

The release bundle holds:

- `Contents/MacOS/ripcord-desktop`, stripped (53 MB). It finds the media library through the rpath `@executable_path/../Frameworks`; the script deletes the build-dir rpath the dev build uses.
- `Contents/Frameworks/libripcordmedia.dylib`, the ScreenCaptureKit and camera code from `capture.swift`, whose install name is now `@rpath/libripcordmedia.dylib`.
- `Contents/Resources/Ripcord.icns`, made with `sips` and `iconutil` from `apps/desktop/assets/icons/icon.png`.
- `Info.plist`: the bundle id, the version from `crates/desktop/Cargo.toml` (0.1.0) as both version keys, `LSMinimumSystemVersion` 14.0 (the deployment target of the binary and of `capture.swift`), and `NSMicrophoneUsageDescription`, `NSCameraUsageDescription` and `NSScreenCaptureUsageDescription`.

The script also repoints the binary from the Nix shell's libiconv to the system's `/usr/lib/libiconv.2.dylib`, which has the same compatibility version, and fails if `otool -L` still shows any `/nix/store` path in the binary or the dylib. Without that, the app would launch only on Macs that have the same Nix store.

The app is 52 MB and the dmg 24 MB. The dmg opens to the app next to an Applications link. **It runs only on Apple Silicon**: the binary is arm64 alone. An Intel or universal build would need the x86_64 target, a second libwebrtc, and `lipo`, and was not tried.

### The copied bundle passes every check on this Mac

The dmg was mounted and the app copied to the worktree's `.amp/in/live/install/`, away from the target dir, then opened with a scratch `RIPCORD_DESKTOP_DIR` against a local server on a fresh data dir.

| Check | Result |
| --- | --- |
| Links nothing from the Nix store | `otool -L` on the binary and the dylib lists only `@rpath/libripcordmedia.dylib`, `/usr/lib` and `/System` paths; the script fails otherwise |
| Loads the media dylib from the bundle | `lsof` shows `Ripcord.app/Contents/Frameworks/libripcordmedia.dylib` |
| Chat | Signed in from the saved session; a message typed in the composer was sent and shown |
| Voice | Joined General Voice; a synthetic peer received the real microphone; watching the peer's share ran at 30 fps |
| Microphone prompt | Appeared on joining, with our usage string |
| Camera prompt | Appeared on Camera, with our usage string. Denied, so no camera image was captured; the app said why |
| Screen Recording prompt | Appeared on Share. macOS shows its own text here, not ours. Denied, since granting needs System Settings; the app pointed to the setting |
| Japanese input method | `nihongo` composed as underlined 日本語; the first Return committed without sending, the second sent |
| Idle footprint, General Text, window visible, 60 s | 65 MB at 5 s, then 57 MB from 10 s on (RSS 94 MB), against a 150 MB budget. c3 measured 74 MB on the dev bundle |

**Voice waits for the first microphone answer.** While the first-run prompt is open, cpal's device open blocks inside Core Audio, so the voice panel shows "Connecting…" until the user answers. Answering either way lets the join finish.

Screenshots, all window-only, in `.amp/in/artifacts/` (local, not committed): `c4-bundle-chat.png`, `c4-bundle-sent.png`, `c4-bundle-voice.png`, `c4-bundle-watching.png`, `c4-bundle-share-denied.png`, `c4-bundle-ime-composing.png`, `c4-bundle-ime-committed.png`, `c4-bundle-ime-sent.png`, `c4-bundle-idle.png`, and the system prompts `c4-prompt-microphone.png`, `c4-prompt-camera.png` and `c4-prompt-screen-recording.png`.

### Without a Developer ID, users meet Gatekeeper and repeated permission prompts

`security find-identity -v -p codesigning` finds no identity on this Mac, so the script signs ad hoc (`codesign --sign -`), the dylib first and then the app. Apple Silicon refuses to run unsigned code, and an ad hoc signature is enough for that. `codesign --verify --deep --strict` passes, and `spctl --assess` rejects the app, as it does any app without a Developer ID.

What users see with this build:

- **Gatekeeper blocks the downloaded app.** A copy with the quarantine flag a browser sets showed "“Ripcord” Not Opened. Apple could not verify “Ripcord” is free of malware…", with only Done and Move to Bin (`c4-gatekeeper-quarantined.png`). macOS 15 and later no longer offer Open in the Control-click menu. The user has to try once, then choose Open Anyway under System Settings, Privacy & Security, or run `xattr -dr com.apple.quarantine /Applications/Ripcord.app`. Until then macOS also runs the app from a randomised read-only path (App Translocation).

- **Every build asks for permissions again.** An ad hoc signature's designated requirement is the code hash, so macOS treats each build as a new app. The rebuilt bundle (a new CDHash) raised the microphone prompt again (`c4-prompt-microphone-rebuilt.png`) and the Screen Recording prompt again, though both had been answered for the previous build. Screen Recording is the costly one: it cannot be granted from the prompt, only by switching Ripcord on in System Settings, and macOS keeps the old, now useless entry in the list. So every update means a trip to System Settings before sharing works, and a growing list of stale Ripcord entries.

- macOS may ask for Keychain access again after an ad hoc update. In a two-build check with Keychain prompts suppressed, macOS denied the second build silent access to the saved session. The original build could still read it. Allow access in the macOS prompt if you trust the new build, then retry in Ripcord. Ripcord cannot bypass the prompt or save tokens to a file instead.

A Developer ID and notarization address Gatekeeper and repeated device permission prompts. The signature's designated requirement becomes the team id and bundle id, so grants survive updates, and a notarized, stapled dmg opens without a warning. Verify Keychain access across two signed builds separately. The release steps would be:

```sh
codesign --force --timestamp --options runtime --sign "Developer ID Application: …" \
  Ripcord.app/Contents/Frameworks/libripcordmedia.dylib
codesign --force --timestamp --options runtime --entitlements Ripcord.entitlements \
  --sign "Developer ID Application: …" Ripcord.app
# make the dmg, sign it the same way, then:
xcrun notarytool submit Ripcord-0.1.0.dmg --keychain-profile … --wait
xcrun stapler staple Ripcord-0.1.0.dmg
```

The hardened runtime that notarization requires blocks the microphone and camera unless the app has the `com.apple.security.device.audio-input` and `com.apple.security.device.camera` entitlements, so `Ripcord.entitlements` needs those two. Screen recording needs no entitlement. Library validation needs no exception, because the dylib is signed by the same team. None of this has been run.

## Linux: an arm64 tarball, built and run in Docker

`scripts/desktop-linux.sh` builds `crates/desktop/packaging/linux/Dockerfile` with a buildx builder of its own and writes `ripcord-desktop-<version>-linux-<arch>.tar.gz` to `$CARGO_TARGET_DIR/linux/`. The archive holds `bin/ripcord-desktop` (stripped, 73 MB), `share/applications/com.ripcord.desktop.desktop` and the icon at 128, 256 and 512 px, so `tar -xzf … -C ~/.local --strip-components=1` installs it for one user. The window's app id is `com.ripcord.desktop`, matching the `.desktop` file, so Wayland can find the icon.

Building needs clang 21 or later: webrtc-sys refuses Debian trixie's clang 19, because LiveKit's libwebrtc ships Chromium's libc++, so the image takes clang 21 from apt.llvm.org. GPUI needs its `wayland` and `x11` features, which `gpui-pre-platform` leaves off by default; the crate turns them on for Linux. The binary links libc, ALSA, xcb, xkbcommon and freetype, and loads Wayland and Vulkan when it runs. **It needs glibc 2.39 or later**, because it is built on Debian trixie: it runs on Ubuntu 24.04 and Debian 13 but not on Ubuntu 22.04 or Debian 12. Building on an older base would need a clang 21 there too. It panics at start on a system without CA certificates, because the HTTP client loads the system's roots; every desktop distribution ships them.

Docker here runs Linux on arm64, so only arm64 was built. An x86_64 build is the same Dockerfile with `RIPCORD_DOCKER_PLATFORM=linux/amd64`, under emulation, and was not run.

### What ran in a container

The tarball ran under Xvfb with Mesa's lavapipe, a software Vulkan, against the same local server on the Mac:

- GPUI picked X11 and drew through wgpu on Vulkan (`llvmpipe`). Chat rendered, including CJK from Noto CJK (`c4-linux-xvfb-chat.png`).
- With `RIPCORD_FAKE_AUDIO=1` (the container has no sound card), it joined General Voice, and the Mac's peer received its tone. Share and Camera were disabled.
- It watched the peer's share at 30 fps through the new image path (`c4-linux-xvfb-watching.png`). RSS stayed between 216 and 230 MB over 80 s while watching, so frames are released from the sprite atlas. On a software renderer this figure says nothing about a real GPU.

## Windows: portable ZIP and stable installer

The [Windows release guide](windows-updates.md) covers the per-user installer, Authenticode, the signed update feed and Windows tests added after this packaging investigation. The original cross-build results below describe that earlier snapshot.

- `crates/desktop/build.rs` embeds `apps/desktop/assets/icons/icon.ico` as resource 1, because GPUI loads resource 1 as the window and taskbar icon.
- `.cargo/config.toml` links the static C runtime on Windows, because LiveKit's prebuilt libwebrtc is built with `/MT`. That also means the zip needs no Visual C++ redistributable.
- A release build has no console window (`windows_subsystem = "windows"`).
- `scripts/desktop-windows.ps1` builds on Windows and zips `Ripcord.exe` as `Ripcord-<version>-windows-x64.zip`. It needs the Visual Studio Build Tools. GPUI compiles its D3D11 shaders with `fxc.exe`, so a release build has to run on Windows.

### A cross check and a debug link pass from Linux

`cargo xwin` in a Debian container, with clang 21, lld and llvm-rc from apt.llvm.org and the MSVC CRT and Windows SDK that cargo-xwin downloads, ran `cargo check` for `x86_64-pc-windows-msvc` on `ripcord-desktop` with no warnings, including webrtc-sys's C++ under clang-cl. A debug `cargo xwin build` with the static C runtime then linked `ripcord-desktop.exe`, warning only that lld could not find the debug symbols of Microsoft's C runtime. That run found one bug, now fixed: the icon resource must name the icon by absolute path, because embed-resource runs llvm-rc on a preprocessed copy without include directories. A release build and anything at run time are unproven: the exe never ran, and the release shaders need `fxc.exe` on Windows. The container used about 13 GB of disk, so it is not kept as a script.

## What the gates leave out on Windows and Linux

The media layer was macOS-only. Voice audio (cpal, the LiveKit SDK and its echo canceller) and watching shares cost little to keep, so they are kept everywhere. The gates are:

| Part | macOS | Windows and Linux now |
| --- | --- | --- |
| Screen, window and camera capture | ScreenCaptureKit and AVFoundation in `capture.swift` | [Windows Graphics Capture and Media Foundation](windows-capture.md); Linux keeps Share and Camera disabled |
| Drawing a watched video | GPUI's `surface` from the decoded CVPixelBuffer, no copy | libwebrtc converts each frame to BGRA and the stage draws it as an image, dropping the last one from the sprite atlas |
| Global push-to-talk and push-to-mute | `CGEventSourceKeyState` polling | Windows polls `GetAsyncKeyState`. Linux hides global shortcuts. |
| Memory stats log | `proc_pid_rusage` | Not logged |

## Unproven on Windows and Linux

Nothing below has run on real hardware:

- **Rendering.** Windows draws through GPUI's DX11 renderer, which never ran. Linux drew only on lavapipe under Xvfb; real GPUs through Vulkan, Wayland compositors, fractional scaling and the GPU memory figures are unmeasured.
- **Input methods.** Windows TSF and IMM, and IBus and Fcitx on Linux, under both X11 (XIM) and Wayland (text-input-v3).
- **Screen readers.** NVDA and Narrator on Windows, Orca on Linux through AT-SPI. GPUI builds the AccessKit tree there, but no one has listened to it.
- **Fonts.** CJK and color emoji fallback depend on the fonts installed; only Noto CJK under Xvfb was seen.
- **Audio backends.** cpal uses WASAPI on Windows and ALSA on Linux (PipeWire and PulseAudio through their ALSA plug-ins). Device latency, and so the echo canceller's stream delay, needs checking on each. Only the fake tone ran on Linux.
- **Capture.** Windows needs hardware checks for display changes, game windows and webcam switching. Linux still needs screen capture and V4L2.
- **Per-app audio.** Windows uses WASAPI process loopback in-process. Verify isolation on real devices. Linux still needs PulseAudio or PipeWire capture.
- **Hardware encode.** The LiveKit Rust SDK has no Windows hardware encoder ([livekit/rust-sdks#835](https://github.com/livekit/rust-sdks/issues/835)), and on Linux only NVIDIA and VAAPI, untested. Shares would encode in software.
- **Global shortcuts.** Check both holds with a fullscreen Windows game in focus. Linux needs separate X11 and Wayland support.
- **The session's location on Windows.** It is saved under `%APPDATA%\Ripcord`, which no one has checked on Windows.
- **Packaging beyond the tarball and zip.** No AppImage, Flatpak, .deb, MSI or MSIX, no Windows code signing (SmartScreen warns on an unsigned exe), and no x86_64 Linux build.
