# Server memory

**The server meets both memory budgets on macOS and in the Linux container.** Idle with a small community, `ripcord-server` holds 16.9 MB in the container and 18.8 MB natively, against a 40 MB budget. In an 8-person call with two 1080p shares, the server plus `livekit-server` holds 127.4 MB in the container and 131.6 MB natively, against 150 MB. Video churn under the publish-once rule costs under 0.1 MB per mute cycle and 0.7 to 0.9 MB per revoke and republish.

On Linux, glibc kept each login's 19 MiB argon2 buffer, so the container's server held 172 MB in the call instead of 19 MB. The server now fixes glibc's malloc threshold itself when it starts, so no install needs a setting for it. The rest of this page gives each figure, where it came from, and how to reproduce it.

| Figure | Budget | macOS, native | Linux container |
| --- | --- | --- | --- |
| Server idle, small community (median RSS) | under 40 MB | 18.8 MB | 16.9 MB |
| Server plus LiveKit, 8 people, two 1080p shares, 150 s (median / max) | under 150 MB | 131.6 / 134.8 MB | 127.4 / 130.6 MB |
| Mute and unmute a published share, per cycle (30 cycles) | (report) | +0.08 MB RSS, +0.03 MB heap | +0.004 MB RSS |
| Revoke, regrant and republish, per cycle (3 cycles) | (report) | +0.89 MB RSS, +0.56 MB heap | +0.73 MB RSS |

Every figure is resident memory (RSS) sampled once a second; the budgets count the server and its `livekit-server` child, not the clients. "Heap" is `livekit-server`'s Go heap in use after a forced garbage collection, read from its pprof handler, which only the native run turns on. Both runs were on this Mac (M-series arm64, macOS 26.6, 12 cores, 48 GB). The native run used a release build of `ripcord-server` and the Homebrew build of `livekit-server` 1.14.0. The container run used the image from `Dockerfile`, built for linux/arm64, in Docker Desktop 27.5 with 8 CPUs, and its media went through Docker Desktop's port mapping on 127.0.0.1.

## The scenario

The harness, `crates/e2e/examples/memory.rs`, starts the server on a fresh data dir and seeds a small community: an Owner and 9 members, 4 text channels, a private voice channel, and 300 Markdown messages. Two clients stay connected, and the server's RSS is sampled for 60 s.

Then 8 `ripcord-voice-peer` processes join the voice channel. Each publishes a microphone tone, and two also share a generated 1920x1080 screen at 30 fps, published once without simulcast as the clients do. Everyone subscribes to everything: 14 screen and 56 audio subscriptions. Each peer decodes what it receives, and the harness waits until every peer decodes every tone and every share at 1920x1080 before it samples for 150 s. At the end of that window every screen subscription was still decoding at 30 fps, natively and in the container.

The churn runs in that same call. The first sharer mutes and unmutes its share 30 times; the harness waits for the server to report the share off and on each time. Then the Owner revokes the sharer's SHARE_SCREEN three times; each time the server unpublishes the share, the peer drops it, the Owner grants it back, and the peer publishes again.

The harness watched its own peers and the macOS VideoToolbox encoder and decoder services throughout and would have stopped at a 2 GB footprint. No peer passed 30 MB and no VideoToolbox service passed 214 MB.

## The server idles at under half its budget

Natively the server held 18.8 MB and `livekit-server` 45 MB, flat for the whole minute. In the container, the server held 16.9 MB and `livekit-server` 52.2 MB.

## An 8-person call stays under 150 MB

Natively, combined RSS climbed in steps to 131 MB during the first minute, held within 1 MB of that for 80 s, and stepped to 134.8 MB at 140 s: a median of 131.6 MB, with 20.7 MB for the server and 110.9 MB for `livekit-server`. That matches spike 2's 118 to 127 MB for the same call against a stub server, which also used simulcast. In the container, combined RSS reached 127.3 MB within 35 s, held there for a minute, and stepped to 130.6 MB by 140 s: a median of 127.4 MB, with 19.4 MB for the server, flat throughout, and 108.0 MB for `livekit-server`.

## Churn grows memory by a fraction of a megabyte a cycle

Muting and unmuting a published share costs almost nothing: +0.08 MB of RSS and +0.03 MB of live heap a cycle natively, and +0.004 MB in the container. That is the case the publish-once rule was chosen for; spike 2 measured about 1.4 MB per share stop and start with simulcast.

A revoke unpublishes the track and the regrant publishes a new one, which LiveKit sets up afresh for 7 subscribers. Three cycles cost +0.89 MB of RSS and +0.56 MB of heap each natively, and +0.73 MB in the container. Three cycles are too few to tell first-use allocations from steady growth; s3's longer run measured +0.04 MB a cycle after the first ten for single-layer republishing. Revokes are moderator actions, so they stay rare. The e2e check `video churn keeps livekit-server's heap flat`, which runs 30 mute and 3 revoke cycles of a screen and a camera, measured +0.084 and +0.006 MB of heap a cycle in this branch's two runs, against its 0.2 MB limit.

## Linux needed a fixed malloc threshold

The first container run held 36.4 MB idle and 171.5 MB for the server in the call, against 18.8 and 20.7 MB natively. The server's memory map showed eight glibc malloc arenas of 19 MB each. Every password hash or check runs argon2 with its default 19 MiB of memory on a blocking thread. After the first such buffer is freed, glibc raises its mmap threshold, so later buffers come from the thread's own arena and stay resident after they are freed. The eight peers signed in together, so eight threads each kept one. The count is bounded only by glibc's arena limit, eight per core, so a burst of sign-ins on a large host could hold hundreds of megabytes.

On Linux with glibc, the first thing the server's `main` does, before any thread starts, is call `mallopt` to fix the mmap threshold at 128 KiB. Setting it explicitly turns off glibc's dynamic threshold, so every block over 128 KiB returns to the system when freed. Because the server sets it, any Linux install gets it, in the image or not, and the image sets no `GLIBC_TUNABLES`. With the fix, the server held 16.9 MB idle and 19.4 MB in the call, and the call's combined figure fell from 281 MB to 127.4 MB. Setting the same threshold through `GLIBC_TUNABLES=glibc.malloc.mmap_threshold=131072` in the image measured 16.7 and 19.0 MB. macOS's allocator already returns large blocks, which is why the native figures did not show it.

## How to reproduce

Take the shared heavy-run lock for either run; each takes about seven minutes. From the repo root, build the binaries the harness uses:

```sh
export CARGO_TARGET_DIR=$HOME/.cache/rc-target/<worktree>
nix develop -c cargo build --manifest-path Cargo.toml --release -p ripcord-server
nix develop -c cargo build --manifest-path Cargo.toml -p ripcord-e2e --features ripcord-client/test-loopback --bin ripcord-voice-peer --example memory
T=$CARGO_TARGET_DIR
```

Natively, with the pinned `livekit-server` that `e2e.sh` caches:

```sh
VOICE_PEER=$T/debug/ripcord-voice-peer BIN=$T/release/ripcord-server \
  RIPCORD_LIVEKIT_BIN=$HOME/.cache/rc-livekit/livekit-server-1.14.0 \
  OUT=.amp/in/mem-native PORT=24991 RTC_PORT=0 $T/debug/examples/memory
```

In the container, after building the image `ripcord-server` as in [self-hosting.md](self-hosting.md). The media port must be free for both TCP and UDP on the host:

```sh
VOICE_PEER=$T/debug/ripcord-voice-peer IMAGE=ripcord-server \
  OUT=.amp/in/mem-docker PORT=24991 RTC_PORT=41000 $T/debug/examples/memory
```

Each run prints its figures and writes them to `summary.json`, with every sample in `rss.csv` and the server and peer logs beside them. `IDLE_SECS`, `STEADY_SECS`, `MUTES` and `REVOKES` change the phase lengths.

## What these runs do not cover

- Linux on real hardware, and amd64. The container ran in Docker Desktop's Linux VM on arm64.
- `livekit-server`'s heap in the container: its pprof port listens on the container's loopback only.
- Whether `livekit-server` hands memory back on Linux after a simulcast leak, which s3 could not check on macOS. Ripcord no longer publishes simulcast, so the runs never exercised it.
- The desktop and iOS budgets, which belong to the client lanes.
