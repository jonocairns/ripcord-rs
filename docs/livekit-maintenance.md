# Check LiveKit's pion fork before re-pinning

LiveKit 1.14.0 ships a pion fork that keeps every unpublished simulcast layer's buffer until the publisher leaves, so Ripcord publishes video without simulcast (see `spikes/livekit/RESULTS.md`). Before pinning a newer LiveKit, read the `replace` line in its `go.mod`:

```sh
curl -s https://raw.githubusercontent.com/livekit/livekit/v1.15.0/go.mod | grep webrtc-pion
```

1.14.0 has `github.com/livekit/webrtc-pion/v4 v4.2.25-warp.5`. Version `v4.2.29-warp.1` or later carries pion's fix (pion/webrtc#3707, "Release stopped streams for undeclared SSRCs"). Only with that fix is it worth revisiting simulcast, and then confirm it with `crates/e2e/examples/churn.rs`, comparing its simulcast phase with its single-layer phase.

To re-pin, take the archive hashes from the release's `checksums.txt`, extract `livekit-server` and hash it, and update `VERSION` and `PINS` in `crates/server/src/voice/livekit.rs` along with the URL and hashes in `Dockerfile`. A unit test fails while the two disagree. Then run `scripts/check.sh`, `scripts/e2e.sh --docker`, and the memory runs in [memory.md](memory.md).
