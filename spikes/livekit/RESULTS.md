# Spike 2 results: server footprint and embedding

**Spike 2 passes all four checks, with one memory risk for s3 to resolve.** With eight participants and two 1080p30 shares, the axum stub plus `livekit-server` 1.14.0 held 118 to 127 MB combined RSS (median) over two to three minutes in four runs, against a 150 MB budget. Today's Bun server plus mediasoup held 181 MB in the same call. Revoking `SHARE_SCREEN` removed the share from every subscriber within 7 ms. Killing the child restored all media within 3.7 s. Only one TCP and one UDP media port were open beyond HTTP.

The risk is share churn. Each time a share stops and starts, `livekit-server` keeps more memory. After 11 cycles the call held 156 MB; after 41 cycles it held 160 to 180 MB. When everyone left, the process kept 170 MB, and only a restart of the child gave it back.

All numbers were measured on this Mac (M-series arm64, macOS 26.6, 12 cores, 48 GB). Every participant ran on the same machine over the LAN address. Raw runs are under `.amp/in/runs/` in the spike worktree and are not committed.

## The scenario

The scenario is one room with eight participants. Two of them share a 1920x1080 screen at 30 fps, and six publish a microphone (a sine tone at a different pitch for each). Everyone subscribes to everything, which makes 56 subscriptions: 14 video and 42 audio. Each participant uses the `livekit` 0.13.0 Rust SDK in one `lk-spike-loadgen` process. Shares publish generated I420 frames through `NativeVideoSource`, and mics publish 10 ms PCM frames through `NativeAudioSource`. The screen content is a static fine pattern with a moving 192x108 block of noise, so the encoder has work on every frame.

Subscribers verify the media they receive by decoding it. Each one reads every remote track through `NativeVideoStream` or `NativeAudioStream` and records frame counts, resolution, and audio peak level. In every run, all 14 video pairs arrived at 1920x1080 and 30.0 fps, and all 42 audio pairs arrived at 100 frames/s with no silent pair. Sharers sent H.264 from VideoToolbox with SDK-default simulcast: a 1080p30 layer and a 540p layer at about 3 fps. That came to about 4.0 Mbit/s each, under the 8.5 Mbit/s cap that today's client uses for 1080p30.

## Pass checks

| Check | Budget | Measured | Result |
| --- | --- | --- | --- |
| Combined RSS, steady, 180 s | under 150 MB and below Bun | median 117.5 / 117.8 / 126.8 / 118.1 MB, max 131.4 MB over four runs | Pass |
| Combined RSS, idle | (report) | 55.3 to 57.4 MB (stub 10.3, livekit-server 45 to 47) | |
| Bun server plus mediasoup worker, same call | (comparison) | median 180.7 MB steady, 272.6 MB idle | LiveKit is lower |
| Combined RSS after repeated share stop and start | (not a pass check) | 156 MB after 11 cycles, 161 to 182 MB after 41 | Over budget |
| Revoke `SHARE_SCREEN` until subscribers lose the track | under 1 s | worst 6.9 ms over 157 trials; every trial reached all 7 subscribers | Pass |
| Kill `livekit-server` until all 56 tracks flow again | under 10 s | 1.3 to 3.7 s over nine runs; child respawned in 11 to 13 ms | Pass |
| Ports beyond HTTP | two (one TCP, one UDP) | TCP 17881 and UDP 17882, no TURN | Pass |

### Memory

The memory figures are the RSS of the stub plus its `livekit-server` child, sampled once a second with `ps`. The stub uses 10 MB idle and 12.6 MB in the call. `livekit-server` uses 45 to 47 MB idle and 95 to 119 MB in the call. In each run, RSS climbed in steps during the first two minutes of the call and then stayed within 1 MB for the rest of the window: it ended at 126 MB in runs 1 and 2 and at 130 MB in run 3. The load generator itself held about 400 MB, which the figures exclude, since in production it is the clients.

### Share churn grows livekit-server's memory

Each revoke trial stops one share and starts it again, so a run with many trials also measures what repeated sharing costs. Combined RSS at the end of the steady call, after the churn, and during a hold afterwards:

| Run | Cycles | End of steady call | After the cycles | Hold afterwards |
| --- | --- | --- | --- | --- |
| 4 | 11 | 126 MB | 156 MB | 156.1 to 156.7 MB for 180 s |
| 5 | 41 | 118 MB | 181 MB | settled at 161 to 164 MB within 60 s |
| 6, `GOMEMLIMIT=100MiB` | 41 | 123 MB | 126 MB | 118 MB, with `livekit-server` CPU at about 300% |
| 7 | 41 | 127 MB | 177 MB | 182 MB in the call; 182 MB for 120 s after everyone left |

Growth is fastest in the first ten cycles (about 3.3 MB each) and slower after that (about 0.8 MB each), with drops when the Go garbage collector returns memory. These runs cannot tell whether it is bounded. Run 6 shows the memory is live data rather than garbage waiting to be freed: with a 100 MiB Go memory limit, RSS stayed near the budget, but after about 25 cycles the collector ran constantly, at about 300% CPU against 25% without the limit. Run 7 shows the room does not own it: LiveKit closed the empty room 20 s after everyone left, and `livekit-server` still held 170 MB at 0% CPU two minutes later, against 45 MB before the call. No run tested a leave without churn, so part of that figure may be what any call leaves behind. A child restart returned it to 45 MB idle, or 110 MB with the call running.

### Revoking a share

`POST /revoke` reads the participant's current permission and calls `UpdateParticipant` without `SCREEN_SHARE` in `can_publish_sources`. LiveKit removes the published track in the same call (`ParticipantImpl.SetPermission`), and every subscriber gets `TrackUnsubscribed`. The timer starts before the HTTP request to the stub and stops at each subscriber's event. Over 157 trials in ten runs, the median per trial was 1.2 to 6.7 ms and the worst was 6.9 ms. The `UpdateParticipant` call took 1 to 5 ms of that. A sharer that tried to publish a screen share again while revoked was rejected (`NOT_ALLOWED`). After `POST /grant`, it published again and every subscriber received frames.

### Killing the child

The loadgen sends `SIGKILL` to the `livekit-server` pid that the stub reports. The stub's supervisor respawns it with the same config in 11 to 13 ms. Every participant recovers through the SDK's full reconnect in the same `Room`, with no rejoin from our code. The membership the stub builds from webhooks is complete again after the restart. Time from the kill until every one of the 56 subscriptions decoded a frame on its new subscription: 1.3, 1.6, 2.2, 2.2, 2.5, 2.7, 3.1, 3.5, and 3.7 s over nine runs. The 3.7 s run predates the client fix described under the recommendations, so the reconnect republished seven stale screen tracks.

### Ports

`lsof -nP -a -p <stub>,<livekit> -i` taken during the call (`ports-in-call.txt`), with established connections omitted:

```
lk-spike-  TCP *:17800 (LISTEN)            stub HTTP: signalling proxy, tokens, webhooks
livekit-s  TCP 127.0.0.1:17880 (LISTEN)    LiveKit HTTP, loopback only
livekit-s  TCP *:17881 (LISTEN)            ICE/TCP media
livekit-s  UDP <each interface>:17882      UDP media mux, one port on every local address
```

No TURN, Prometheus, or ephemeral UDP sockets are open. The ephemeral sockets only stayed away once `rtc.node_ip` was set; see the recommendations.

## The Bun baseline and what it covers

`baseline/run.ts` runs the same call against the v2.8.0 `sharkord-macos-arm64` release binary (sha256 checked against GitHub's digest). It uses a fresh data directory, loopback WebRTC on port 40004, and its embedded mediasoup worker. The eight peers are headless Chromium pages running `mediasoup-client` (`baseline/peer.ts`), with tRPC calls copied from `apps/ios/Tools/peer.ts`. No Rust mediasoup client exists, so the two runs use different peers. The baseline sharers use today's client settings: H.264, one L1T3 layer, and an 8.5 Mbit/s cap. They draw the same pattern on a canvas. Setting it up took well under the hour allowed, so the baseline covers the full media scenario: all 14 video pairs at 1920x1080 and 29.3 fps, and all 42 audio pairs carrying sound.

| | Idle | Steady, 180 s (median / max) |
| --- | --- | --- |
| Bun server | 264.7 MB | 165.6 / 165.9 MB |
| mediasoup worker | 8.0 MB | 15.2 / 15.3 MB |
| Combined | 272.6 MB | 180.7 / 181.1 MB |

The Bun process's RSS depends on when its garbage collector returns memory, not only on load. Idle was sampled during the first minute after start and is higher than the steady figure. A 20-second shakedown, about 90 s after launch, held 305 MB combined. The baseline does not cover share revocation or worker restart, because those are LiveKit pass checks rather than part of the comparison. The two runs also differ in send rate: the baseline sharers sent 2.7 Mbit/s on one layer, while the LiveKit sharers sent 4.0 Mbit/s on two layers. The SFU forwards more bytes in the LiveKit run, so that difference does not favour LiveKit.

## Recommendation for s3

Config and supervision:

- Pin `livekit-server` by sha256. v1.14.0 publishes no macOS asset; its `checksums.txt` lists only Linux and Windows. The stub uses Homebrew's `arm64_tahoe` bottle of the same tag, which is pinned by blob digest and by binary hash. For s4's Docker image, use `livekit_1.14.0_linux_*.tar.gz` and verify it against `checksums.txt`.
- Generate the config with `bind_addresses: ["127.0.0.1"]`, `rtc.tcp_port`, `rtc.udp_port` (a single port), `use_external_ip: false`, an explicit `rtc.node_ip`, a random API key and secret for each start, and a webhook URL back to our own HTTP port. **Without `node_ip`, LiveKit gives every server-side peer connection public STUN servers, and each connection opens an extra ephemeral UDP socket.** During the call that came to 48 extra ports. A deployment behind NAT sets `node_ip` to its public address.
- Proxy `/rtc`, `/rtc/v1`, and `/rtc/validate`, including the WebSocket upgrade, through our HTTP port. In this test the proxy was a plain hyper client with `copy_bidirectional` (`proxy` in `stub/src/main.rs`).
- Supervise the child with a restart loop and kill it on our own shutdown. Clear the membership the webhooks built when the child restarts, because the new SFU starts empty and participants rejoin through webhooks. A one-second back-off on fast crashes is enough.
- Change grants live with `UpdateParticipant` and the participant's current `can_publish_sources`. Mint tokens with `can_publish_sources` scoped per user (empty means listen-only) and `can_publish_data: false`.

Memory under share churn:

- Before building on these numbers, profile the growth. Set `debug_handler: {port: N}` (it binds per `bind_addresses`, so loopback), take `/debug/pprof/heap` before and after 40 share cycles, find what `livekit-server` keeps per published track, and report it upstream. Run a few hundred cycles to see whether the growth levels off.
- `GOMEMLIMIT` alone is not a fix: at 100 MiB it held memory down but cost about 300% CPU in steady GC.
- If the growth is unbounded, the supervisor can restart the child while no one is in a call and RSS is over a threshold. A restart costs nothing then, and returns the process to 45 MB. During a call, a restart costs 1.3 to 3.7 s of media.

**Decided in s3: publish every video track once per session, without simulcast, and mute it between uses.** s3's profile found the growth is live heap, about 1.45 MB per share stop and start, linear over 200 cycles and again after a child restart. It sits in `bucket.(*Bucket).createSlots`, reached from `MediaTrack.AddReceiver`. A follow-up reading of LiveKit's pion fork traced it to simulcast video only: each unpublished simulcast layer's receive buffer stays reachable until the publisher leaves. Audio and video published with `simulcast: false` are freed. So:

- Screen share and camera are each published once per voice session with simulcast off. Between uses the client mutes the track and stops capture. It unpublishes only when the server revokes the source, or when the preset or codec changes.
- The server reports `sharingScreen` and `webcamEnabled` only while the track is published **and** unmuted. LiveKit 1.14.0 sends no webhook for mutes, so the server polls participant track state once a second in rooms that have video published.
- Revoking `SHARE_SCREEN` or `WEBCAM` still unpublishes the track server-side in the same `UpdateParticipant` call, muted or not, so a muted track cannot be unmuted after a revoke. The client then drops its publication, as below.
- The supervisor keeps restarting the child once no one has been in voice for two minutes and its RSS is over 80 MB, as a safety net.

s3's measurement confirms it. The run used one room that never emptied, with one sharer (640x360 VP8, mic on) and three listeners. The Go heap was read after a forced GC, 50 cycles per phase, all on one build (`crates/e2e/examples/churn.rs`, kept out of the suite):

| Phase | Heap at start → end | Per cycle | livekit-server RSS |
| --- | --- | --- | --- |
| Mute and unmute one published share, no simulcast | 17.3 → 17.8 MB | +0.01 MB | 80.0 → 80.5 MB |
| Unpublish and republish, no simulcast | 17.8 → 22.8 MB | +0.10 MB (+0.04 after the first 10) | 88 → 102 MB |
| Unpublish and republish, simulcast | 18.6 → 92.2 MB | +1.47 MB, linear | 102 → 211 MB |
| The sharer leaves, listeners stay (30 s, 150 s) | 92.2 → 15.1, 14.3 MB | | 211 MB |
| Everyone leaves (25 s) | 10.2 MB | | 212 MB |
| Eight participants, each with a mic and a muted published share | 45.5 MB | | 212 MB |

- **The simulcast leak is freed when its publisher leaves.** RSS on macOS does not come back, even though Go reports the memory released: 129 MB of HeapReleased at 150 s. On Linux, Go's `MADV_DONTNEED` should return it; that is unverified.
- **The idle restart took the child back to 48 MB.**
- **Eight muted shares cost 35 MB of heap over an empty server.** Most of it is per-subscriber forwarding state (`rtpstats.NewRTPStatsSender`, `sfu.newSequencer`) for 8 × 7 subscriptions, plus each published track's receive buffer. It is fan-out, not a leak.
- The e2e check `video churn keeps livekit-server's heap flat` runs 30 mute and unmute cycles of a screen and a camera, then 3 revoke, regrant and republish cycles. It measured +0.03 MB a cycle.
- e2e asserts that mute and unmute cycles of a screen and a camera, plus revoke, regrant and republish cycles, grow livekit-server's live heap by under 0.2 MB a cycle.
- Revisit simulcast once a LiveKit release pins webrtc-pion v4.2.29-warp.1 or later. To check a release, read the replace line in its `go.mod`. v1.14.0 has `replace github.com/pion/webrtc/v4 => github.com/livekit/webrtc-pion/v4 v4.2.25-warp.5`, which leaks. `v4.2.29-warp.1` or later carries pion's fix (pion/webrtc#3707, commit `032822e0`, "Release stopped streams for undeclared SSRCs"): `RTPReceiver.Stop()` now removes the stream from `DTLSTransport.simulcastStreams`. To confirm on a new pin, run `crates/e2e/examples/churn.rs` and compare its simulcast phase with its single-layer phase.

Client behaviour that s3's e2e and c3 must handle:

- **Use dual peer connections (`RoomOptions::single_peer_connection = false`).** The SDK default of a single peer connection fails against 1.14.0 on a host with several interfaces. The client's offer keeps adding TCP candidates until it exceeds the server's new 256-candidate limit (`limits.MaxICECandidates`), and the server rejects it with "remote description exceeds transport limits". In the shakedown runs, offers carried 259 to 1,043 candidates and no subscription bound. Report this upstream.
- **Unpublish a revoked source on `RoomEvent::ParticipantPermissionChanged`.** The server stops forwarding a revoked track, but the SDK keeps the local publication. After a re-grant and a new publish, the SDK holds both. On the next full reconnect it republishes all of them, so after the child restart a sharer had seven screen tracks live. The handler in `join_and_listen` fixes this; afterwards each peer held one publication after the restart.

Synthetic participants for the e2e suite:

- Reuse the loadgen pattern. Publish generated I420 frames and PCM tones through native sources, read every subscribed track through `NativeVideoStream` or `NativeAudioStream`, and assert frame counts, resolution, and audio peak level. Check a share's disappearance with `TrackUnsubscribed`. Without decoding received frames, a test cannot tell that media flowed.
- Keep shares at 1080p in the e2e test only if it needs them; 320x180 gives the same signal faster.

Build cost of the SDK:

- A cold release build of the `livekit` crate took 83 s wall and 358 s CPU on this machine. `webrtc-sys` downloads a prebuilt libwebrtc (`webrtc-a6e4448`, a 272 MB zip) instead of compiling it.
- The download unpacks to 1.1 GB inside the target directory, once for each profile (`build/scratch-*/out/livekit_webrtc`). This spike's release builds take 3.7 GB of the shared `server` target directory. A loadgen binary with libwebrtc statically linked is 34 MB.
- The stub alone (`livekit-api`, no libwebrtc) builds to a 10 MB binary. Keep the server crate on `livekit-api` and put the `livekit` crate only in `e2e`, so the server build never pulls libwebrtc.

## How to reproduce

From the worktree root:

```sh
# LiveKit: builds both binaries, starts the stub (which downloads and supervises
# livekit-server), records idle ports, then runs the scenario.
IDLE_SECS=30 STEADY_SECS=180 TRIALS=10 AFTER_RESTART_SECS=150 \
  rust/spikes/livekit/run.sh .amp/in/runs/livekit

# Share churn: 40 revoke and republish cycles, then a hold. GOMEMLIMIT reaches the
# child through the stub's environment. KILL=0 with AFTER_LEAVE_SECS holds the
# process after everyone leaves instead of restarting it.
IDLE_SECS=5 STEADY_SECS=60 TRIALS=40 AFTER_CHURN_SECS=60 AFTER_RESTART_SECS=10 \
  rust/spikes/livekit/run.sh .amp/in/runs/churn
KILL=0 IDLE_SECS=5 STEADY_SECS=60 TRIALS=40 AFTER_CHURN_SECS=30 AFTER_LEAVE_SECS=120 \
  rust/spikes/livekit/run.sh .amp/in/runs/churn-leave

# Baseline: installs the iOS fixture's JS dependencies if missing, downloads the
# v2.8.0 server binary, and runs the same call with Chromium peers.
IDLE_SECS=60 STEADY_SECS=180 rust/spikes/livekit/baseline/run.sh .amp/in/runs/bun
```

Each run writes `summary.json` (every figure above), `rss.csv` (one sample per second, labelled by phase), `ports-in-call.txt`, and the server logs. The stub listens on port 17800 and LiveKit on ports 17880 to 17882; the baseline uses 4994, 5194, and 40004. Stop any other `livekit-server` that holds those ports first. The loadgen's settings are listed at the top of `loadgen/src/main.rs`.
