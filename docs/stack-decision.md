# Ripcord Rust port: stack decision

Researched 2026-12-11 from crates.io, GitHub releases and issues, vendor docs, and the current checkout. Versions and dates below are as published on that day.

## The chosen stack

Build a Rust server on axum and SQLite that supervises a pinned LiveKit server as its SFU. Build a native desktop app in GPUI that uses the LiveKit Rust SDK (libwebrtc) for media, with the existing capture sidecar code folded into the app. Keep iOS in SwiftUI with the LiveKit Swift SDK. Put the protocol client, state, and permission logic in one Rust core crate that desktop links directly and iOS (later Android) calls through UniFFI. Replace tRPC with a new, versioned JSON protocol over one WebSocket, and keep the SQLite schema and file URLs compatible so cutover is a restart.

The SFU choice is close. The UI and client media choices are not.

## SFU: LiveKit as a supervised sidecar (close call against the mediasoup crate)

LiveKit wins because it is the only candidate with maintained first-party clients for every platform we must ship. The server is at [v1.14.0 (2026-12-10)](https://github.com/livekit/livekit/releases/tag/v1.14.0), the [Rust SDK](https://github.com/livekit/rust-sdks) at `livekit` 0.13.0 (2026-12-07), Swift at 2.21.0 (2026-12-07), Android at 2.32.0 (2026-12-09). Two products of our shape already run on it: [Zed](https://github.com/OpenAgentsInc/openagents/blob/8f84d05896ef14edee491621bf977ee5315cc8ed/docs/teardowns/2026-07-30-livekit-armada-buzz-zed-teardown.md) keeps its own server as the authority, mints LiveKit tokens, and uses the Rust SDK for mic and screen share on macOS, Windows, and Linux; [Stoat (formerly Revolt)](https://stoat.chat/release-notes/93eb1f4ec77444ca9fb13617e0e6c0b1) is a self-hosted Discord-like with a Rust backend and LiveKit voice (its [GitHub organisation](https://github.com/stoatchat) carries a pinned `livekit-server`), including screen share with audio.

It also fits Ripcord's model with little glue. LiveKit's track sources (microphone, camera, screen share, screen share audio) match our stream kinds, and token grants can limit which sources a user may publish, which covers `SPEAK`, `SHARE_SCREEN`, and listen-only. The SDKs own reconnection, ICE restart, simulcast, SVC for VP9 and AV1, and dynacast. That removes most of `runtimes/voice.ts`, the 30 voice routes, and the client recovery state machine that `docs/voice/*.md` describes. An embedded TURN server comes with it; Ripcord has none today.

The cost is a second process written in Go. It cannot link into the Rust binary. The release ships as a 20 MB archive for Linux (amd64, arm64, armv7) and Windows, so we bundle it the way the current build already embeds and spawns `mediasoup-worker` (`apps/server/src/utils/embeds.ts`). It needs [one TCP and one UDP media port](https://docs.livekit.io/transport/self-hosting/ports-firewall) and its signalling can be proxied through our HTTP port. Memory is the open question: the only measurement I found is [206 MB RSS with 20 video publishers and 10 subscribers](https://iron-mind.ai/blog/livekit-sfu-capacity-2-vcpu-4gb-vps-benchmark). I found no figure for a room of our size, and neither LiveKit nor mediasoup publishes memory per participant, so spike 2 measures it.

| | mediasoup crate | LiveKit | str0m | webrtc-rs |
| --- | --- | --- | --- | --- |
| Latest release | 0.36.0, 2026-12-07 | v1.14.0, 2026-12-10 | 0.26.0, 2026-11-22 | 0.21.3, 2026-12-07 |
| In our process | Yes (C++ worker thread) | No (Go child process) | Yes (pure Rust) | Yes (pure Rust) |
| Ready SFU | Yes | Yes | No, a library | No, a library |
| Native client SDKs | C++ only; community Swift | Rust, Swift, Android, JS | None | None |

The mediasoup crate is the runner-up and the fallback. It is maintained by the core team (at least 100 commits under `rust/` since June), runs in-process with the lowest memory, and is the SFU Ripcord's screen share tiers are already tuned on. The [changelog](https://github.com/versatica/mediasoup/blob/v3/rust/CHANGELOG.md) shows VP9 and AV1 simulcast and a complete Dependency Descriptor in 0.34, and a June fix for the exact comedia-plus-SRTP PlainTransport path our app-audio ingest uses ([#1827](https://github.com/versatica/mediasoup/issues/1827)). I rejected it for three reasons:

1. Nobody maintains a native client for it outside C++. A GitHub search found no Rust mediasoup client. iOS depends on [VLprojects/mediasoup-client-swift](https://github.com/VLprojects/mediasoup-client-swift), which has one committer, 23 open issues, and no release since July. Android has nothing current. We would write and own a mediasoup client in Rust.
2. All reconnect and recovery logic stays ours and must be rewritten for each native client.
3. The bandwidth estimator was replaced in 0.33 with a port that has an open collapse bug ([#2045](https://github.com/versatica/mediasoup/issues/2045), tracked in [#2069](https://github.com/versatica/mediasoup/issues/2069)), and the two maintainers say they are short of time.

Rejected outright: [str0m](https://github.com/algesten/str0m) and [webrtc-rs](https://github.com/webrtc-rs/webrtc) are WebRTC libraries. We would write layer selection, bitrate allocation, and keyframe handling ourselves; str0m's README calls a full SFU "a significant undertaking", and SFU builders report slow layer recovery ([#1104](https://github.com/algesten/str0m/issues/1104)). The webrtc-rs 0.21 line is a rewrite that first shipped in September.

## Client media: LiveKit SDKs on libwebrtc, with our own capture

Desktop uses the `livekit` and `libwebrtc` crates. They provide hardware H.264 and H.265 on macOS and on Linux with NVIDIA or AMD, a `DesktopCapturer` that covers Windows, ScreenCaptureKit, X11, and the Wayland portal, and raw audio and video sources we can feed. Follow Zed's layout: capture and play audio with `cpal`, run libwebrtc's audio processing module for echo cancellation and noise suppression, and publish frames into native sources. Per-app and system audio come from the existing sidecar code (WASAPI process loopback, ScreenCaptureKit, PulseAudio or PipeWire), moved in-process and published as a screen-share-audio track. This replaces the PlainTransport SRTP ingest. The Rust SDK does not yet do adaptive streaming, so the app chooses which layer of a watched stream to receive. iOS uses the LiveKit Swift SDK; Android later uses the official SDK.

Rejected:

- The OS webview's WebRTC. Distro WebKitGTK has never shipped WebRTC, and [WebKitGTK 2.54 disables it entirely](https://webkitgtk.org/2026/09/16/webkitgtk-2.54-highlights.html) until 2.56. One team [ended up shipping Chromium again on Linux](https://blogs.lupyd.com/blog/tauri-webrtc-video-calls-linux-cef).
- str0m or webrtc-rs on the client. str0m's own feature table lists no capture, encode, decode, adaptive jitter buffer, or audio render.
- Raw libwebrtc with our own signalling. This is the mediasoup fallback path, and it is more code for no user benefit.

## Client shell: GPUI on desktop, SwiftUI on iOS, one Rust core

A native UI is the only option that meets the memory goal. A webview shell does not: on Windows, WebView2 is Chromium, and measurements put Tauri at [141.6 MB against Electron's 143.3 MB](https://dawloom.com/blog/tauri-vs-electron-vs-wpf-benchmark) and [108 MB against 103 MB](https://lleg.dev/posts/electron-vs-tauri-empty-window-memory). A [ten-framework comparison](https://goldstrikearch.github.io/rust-gui-desktop-ecosystem-state) measured 79 to 109 MiB for native-rendered Rust apps against 208 to 211 MiB for webview apps running the same dashboard, with GPUI lowest. Native media also needs a native surface to draw video.

[GPUI](https://github.com/zed-industries/gpui) is the pick among native toolkits because Zed already ships it with libwebrtc video and screen capture. It moved to [its own repository under Apache-2.0](https://zed.dev/blog/gpui-own-repository) with 0.3.0 on 2026-12-09 and has [AccessKit adapters](https://gpui.rs/docs/app/accessibility) for all three desktops. [gpui-component](https://github.com/longbridge/gpui-component) 0.13.0 adds text inputs, virtual lists, and Markdown and HTML rendering. It is pre-1.0 and has 20 open IME issues, so text input is a spike.

Rejected:

- Tauri 2 with the existing React UI. It ships soonest, but it saves no memory on Windows and has no calls on Linux. The CEF runtime is a [Tauri 3 alpha](https://v3.tauri.app/develop/cef) and is Electron-sized.
- [Slint](https://slint.dev/blog/slint-1.19-released) 1.19. It is stable and runs on iOS and Android, but selectable styled text only arrived in 1.19, the free license requires attribution, and I found no shipped app that pairs it with libwebrtc. It is the fallback if GPUI fails spike 3.
- iced (last release December 2025, no accessibility bridge), egui (immediate mode, weak rich text), Dioxus native (Blitz is in beta).

iOS stays SwiftUI and gains the shared core through [UniFFI](https://mozilla.github.io/uniffi-rs/latest/) 0.33, the pattern [Element X](https://github.com/element-hq/element-x-ios) and Firefox ship. GPUI's iOS support is experimental. Media on mobile stays in the platform SDK so CallKit and audio session handling work.

## Server crates and protocol

- Web: `axum` 0.8 on `tokio`, with its built-in WebSocket support.
- SQLite: `sqlx` 0.9 in WAL mode with one writer connection, for compile-time checked queries and built-in migrations. `rusqlite` 0.44 is equally sound; this is close and low stakes. The first migration must adopt a database that Drizzle created.
- Auth: `argon2` 0.6 (current hashes are argon2id from `Bun.password`), `totp-rs` 6, `jsonwebtoken` 12 for the access token, opaque hashed refresh tokens as today, and `livekit-api` 0.12 for room tokens and admin calls.
- Protocol: JSON over one WebSocket with three frame kinds (request, response, event) and a single ordered event stream with a sequence number for resume. Types live in one `ripcord-protocol` crate that the server and the client core share. Rejected: gRPC (poor fit for push over one mobile socket), `rspc` (no release since February 2025), and a binary encoding (harder to debug, and serde lets us switch later).

## Wire compatibility: define a new protocol

Do not stay wire-compatible with tRPC. With LiveKit, the old clients lose voice whatever the text protocol does, so compatibility would only carry text for clients the owner is replacing. It would also freeze about 50 separate subscriptions and the handshake sequence into the new server. Keep these instead:

- The SQLite schema, so the Rust server opens the existing database and rollback is starting the old server.
- The `/public/<name>` route and its access-token HMAC, because stored messages link to it.
- The existing router tests, ported as the behaviour specification.

If spike 2 fails and we fall back to the mediasoup crate, reverse this: the current clients could then run against the Rust server, and that is worth the cost as a correctness check.

## Risks

1. Native media on Windows. The Rust SDK has no shipped Windows hardware encoder ([#835](https://github.com/livekit/rust-sdks/issues/835), [#1282](https://github.com/livekit/rust-sdks/issues/1282)), so 1440p30 and 1080p60 screen share may be CPU-bound. [spike-win-share](spike-win-share.md) found the software encoder holds both at about 5% CPU on a desktop share, and that #1282 with its fixes works on NVIDIA and AMD; gameplay is unmeasured. The SDK has 238 open issues, including memory retention on Windows ([#1277](https://github.com/livekit/rust-sdks/issues/1277)) and a leak with several remote publishers ([#1378](https://github.com/livekit/rust-sdks/issues/1378)). Zed [pins a fork at 0.7.32](https://github.com/zed-industries/zed/blob/main/Cargo.toml) while upstream is at 0.13.
2. The UI rewrite. The React client's editor, embeds, and admin screens must be rebuilt on a pre-1.0 toolkit with young accessibility support.
3. The sidecar. It adds memory and a process to supervise. LiveKit's docs and SDK README now lead with AI agents, so self-hosted chat is not its main market.
4. Cutover. Without wire compatibility, server and desktop must reach parity before anyone switches. The served browser client goes away in v1.

## Spikes to run first

1. Native media path. A GPUI window joins a self-hosted LiveKit room, publishes mic through the audio processing module, and shares a screen at 1440p30 and 1080p60 with app audio from the sidecar code, on Windows and macOS. Pass: the receiver's stats show at least 27 fps and 54 fps for 10 minutes on the weakest Windows machine we support; a speaker-and-mic test produces no echo; client memory in a five-person call watching one 1080p share is under 250 MB and under half the Electron client's in the same call; 20 publish and unpublish cycles leave memory within 30 MB of the start.
2. Server footprint and embedding. An axum stub spawns the pinned `livekit-server` with generated config, proxies signalling, mints source-scoped tokens, and tracks who is in each room. Pass: with eight participants and two 1080p shares, combined memory is under 150 MB and below today's Bun server plus mediasoup worker in the same scenario; revoking `SHARE_SCREEN` stops a share within one second; killing the child process restores calls within 10 seconds; only two ports beyond HTTP are exposed. Fail: switch to the mediasoup crate and keep the libwebrtc client layer.
3. Chat in GPUI. A channel with 10,000 messages shows Markdown, custom emoji, mentions, and attachments, with a composer that has mention and emoji completion. Pass: Japanese and Pinyin input commit correctly on Windows, macOS, and Linux; scrolling holds 60 fps; memory is under 150 MB idle and 10 s after scrolling, and under 250 MB while scrolling with no growth on a second pass, at a 1200x800 pt window (amended after the macOS run: the GPU driver holds about 100 MB while any window presents frames, whatever the toolkit; see spike-desktop-chat.md); VoiceOver and NVDA can read the channel list and messages and send a message. Fail: move the shell to Slint.

## Where the choice is close

- LiveKit against the mediasoup crate. Choose mediasoup if spike 2 misses its memory budget, or if the owner values one process and a server-first migration with today's clients above ready-made native SDKs.
- `sqlx` against `rusqlite`. Either works.
- A UniFFI core for iOS against a hand-written Swift client. The core pays off once Android is real.
