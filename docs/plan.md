# Ripcord Rust port plan

We are rebuilding Ripcord in Rust as a self-hosted, Discord-like app with a low memory footprint, native apps for macOS, Windows, Linux and iOS, and Android later. The stack is fixed by [stack-decision.md](stack-decision.md), and the v1 scope comes from section 10 of [feature-inventory.md](feature-inventory.md). This file says how the work is split, what "working" means, and how each chunk gets verified.

## Stack (locked)

- Server: axum 0.8 on tokio, sqlx on SQLite (WAL, one writer), argon2, totp-rs, jsonwebtoken, and livekit-api. It supervises a pinned `livekit-server` child process as the SFU.
- Protocol: a new versioned JSON protocol over one WebSocket, with types in the `ripcord-protocol` crate. It is not wire-compatible with tRPC.
- Client core: the `ripcord-client` crate owns the connection, reconnect, request API, and a state store that applies events. Desktop links it directly, and iOS calls it through UniFFI.
- Desktop: GPUI plus gpui-component, with media through the `livekit` Rust SDK. Per-app audio capture and global push-to-talk come from `apps/desktop/sidecar` and run in-process.
- iOS: SwiftUI with the LiveKit Swift SDK, plus the shared core through UniFFI.

**Gate:** the server footprint spike (spike 2 in stack-decision.md) must pass before voice work builds on LiveKit. If it fails, switch the SFU to the mediasoup crate and tell the top coordinator.

## Kept from the current app

- The SQLite schema. The Rust server opens an existing v2.8 database and creates the same schema for a new one, so rollback means starting the old server. New tables or columns are additive.
- Password hashes: argon2id PHC strings from `Bun.password` verify unchanged.
- `/public/<name>` and its private-channel access-token HMAC, because stored messages link to it.
- The behaviour in `apps/server/src/routers/__tests__`, which serves as the spec for permissions, voice visibility, and message semantics. Port the cases that matter, not every test.

## Required diagnostics

Desktop, iOS and the server must trace routine interactions and failures with OpenTelemetry before switching. Clients send approved events to the API, which writes them alongside its own events in [Docker logs](diagnostics.md#client-and-server-events-in-docker-logs). Follow the [privacy requirements and verification steps](../PRD.md). This supersedes the original inventory’s recommendation to defer tracing.

## Dropped or deferred in v1

The served browser client, threads, expiring attachment links, plugins, IPTV, the PlainTransport app-audio ingest (replaced by a screen-share-audio track), server self-update, Sentry, and the activity-log viewer. The activity log is still written. Rank 17 adds [optional iOS voice alerts](self-hosting.md#optional-ios-voice-alerts) beyond the original scope.

## Protocol shape

One WebSocket at `/ws`. The client's first frame authenticates, and the server answers with a `ready` event that holds the full starting snapshot: the server, the user, roles, categories, channels the user can see, members with presence, emojis, voice states, and read states. After that:

- Request: `{"t":"req","id":7,"m":"messages.send","p":{...}}`
- Response: `{"t":"res","id":7,"ok":{...}}` or `{"t":"res","id":7,"err":{"code":"forbidden","message":"..."}}`
- Event: `{"t":"ev","seq":42,"e":"message.created","d":{...}}`

Events form one ordered stream per connection. On reconnect, the client takes a fresh `ready` snapshot; v1 has no event replay. Message content on the wire is Markdown with mention and custom-emoji tokens. Legacy HTML rows convert to Markdown when served. HTTP stays for login, refresh, logout, 2FA, upload, and file serving.

## Layout

```
Cargo.toml            workspace
crates/protocol       shared wire types and permission enums
crates/server         the ripcord-server binary
crates/client         ripcord-client: connection, API, state store
crates/desktop        GPUI app
crates/ffi            UniFFI bindings for iOS (later)
crates/e2e            end-to-end suite
ios/                  SwiftUI app
scripts/check.sh      fmt, clippy -D warnings, unit tests
scripts/e2e.sh        the self-verifying end-to-end suite
docs/
```

## Lanes and chunks

Each chunk is a branch named after it, built by one thread and reviewed by a different one. The lane's coordinator merges it into `main` once review fixes land and `check.sh` and `e2e.sh` pass.

### Server lane

- `s0-foundation`: the workspace, `protocol`, the server skeleton (config, data dir, SQLite adoption, migrations, JSON logs), auth over HTTP (login with registration, invites and the join password, refresh rotation with reuse detection, logout, TOTP 2FA with recovery codes, the secret-token ownership claim, owner seeding), the WebSocket gateway (auth frame, request dispatch, `ready`, events, ping, kick and ban close codes), a minimal `client` crate (connect, authenticate, request, event stream), and the `e2e` crate with first scenarios.
- `s-spike-livekit`: spike 2, run alongside `s0`. It gates voice.
- `s1-admin`: the permission engine, roles, categories, channels including private channels and both override kinds, invites, server settings, users (profile, status, presence), and moderation (kick, ban, unban, delete, reset password, reset 2FA).
- `s2-messaging`: send, edit, delete, paginated history, Markdown content with legacy HTML conversion, reactions with custom emoji, typing, read state, uploads (temporary files, promotion, quotas), the stored images (the server logo, custom emojis, avatars, and banners), Range serving on `/public` with token checks and rotation, and the orphan-file cleanup job.
- `s3-voice`: a production LiveKit supervisor, voice join and leave that mint source-scoped tokens (SPEAK, SHARE_SCREEN, WEBCAM, listen-only), voice state and membership, mute and deafen, a seat that survives a short disconnect, permission changes that update live grants, and removal on kick or visibility loss. Its e2e uses synthetic LiveKit participants that publish and subscribe. Video (screen share and camera) is published once per voice session without simulcast and muted between uses, because livekit-server 1.14.0 keeps each unpublished simulcast layer's buffer until the publisher leaves (about 1.4 MB per share stop and start); voice state shows video as on only while it is published and unmuted. The supervisor restarts an idle livekit-server as a safety net. See `spikes/livekit/RESULTS.md`.
- `s4-packaging`: one Docker image with the server and `livekit-server`, a self-hosting guide, and measured memory figures.

### Client lane

- `c-spike-desktop`: spikes 1 and 3 on macOS. A GPUI window renders a 10,000-message channel and has a composer, then joins a LiveKit room, publishes the mic through echo cancellation, shares the screen with audio, and watches a remote share. Windows and Linux cannot be tested on this machine; note what is unproven there.
- `c1-client-core`: grows `client` into a state store that applies events, with reconnect and permission helpers.
- `c2-desktop-chat`: server setup and login, 2FA, the channel and category list, the chat view, the composer with mentions and emoji, uploads, reactions, unread state, the member list with presence, profiles, and the admin screens the owner needs (channels, roles, invites, settings, moderation).
- `c3-desktop-voice`: join and leave, the mic with processing, mute and deafen, global push-to-talk, speaking indicators, device selection, webcam, screen share with app or system audio, and watching shares.
- `c4-desktop-packaging`: a macOS `.app` bundle, plus build configs for Windows and Linux that are built here only if possible.

### iOS lane (starts after `c1`)

- `i1-ffi`: a UniFFI wrapper of `client` packaged as an XCFramework.
- `i2-ios-app`: SwiftUI sign-in, channels, chat, voice through the LiveKit Swift SDK, and watching shares, with XCUITests against a local server.

## Definition of working

- `scripts/e2e.sh` exits 0 on this Mac. It starts a real server with a fresh data dir and a real `livekit-server`, then drives several clients through these scenarios: register and log in, 2FA, the owner claim, channel and role administration, private channel visibility, messaging with edits, reactions, uploads and read state, kick and ban, voice join with real media flowing between participants, and permission revocation that stops a share. It also runs the desktop's headless GPUI tests and, once the iOS lane lands, the iOS UI tests.
- The desktop app builds and runs on macOS, and its chat and voice work against a local server. Screenshots in `.amp/in/artifacts` show each main screen.
- An existing v2.8 database opens, and its users log in with their old passwords.

## Memory budgets

Chase these only as far as the budget, not further.

- Server alone, idle with a small community: under 40 MB RSS.
- Server plus LiveKit, with 8 participants and two 1080p shares: under 150 MB combined.
- Desktop idle in a text channel: under 150 MB. While scrolling or otherwise drawing frames: under 250 MB, because the GPU driver holds about 100 MB while a window presents frames. In a five-person call watching one 1080p share: under 250 MB, including the macOS video decoder service. These desktop budgets apply at a window of about 1280x820 points. GPU drawables grow with the window's pixels in any GPU-drawn app, so record maximized figures (350 MB footprint, 383 MB with the decoder, maximized on a 6K display) but do not gate on them.
