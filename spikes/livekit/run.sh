#!/usr/bin/env bash
# Runs the spike 2 scenario: builds both binaries, starts the stub (which fetches and
# supervises livekit-server), records idle ports, then runs the load generator.
# Usage: rust/spikes/livekit/run.sh [out-dir]. Loadgen settings pass through the
# environment (see loadgen/src/main.rs).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/Users/jono/.cache/rc-target/server}
out=${1:-.amp/in/runs/$(date +%Y%m%d-%H%M%S)}
mkdir -p "$out"

nix develop -c cargo build --release --manifest-path rust/spikes/livekit/Cargo.toml
bin=$CARGO_TARGET_DIR/release

SPIKE_DIR=${SPIKE_DIR:-.amp/in/spike} "$bin/lk-spike-stub" >"$out/stub.log" 2>&1 &
stub=$!
trap 'kill "$stub" 2>/dev/null || true; wait "$stub" 2>/dev/null || true' EXIT
until curl -sf localhost:17800/status | grep -q '"livekit_pid":[1-9]'; do sleep 0.2; done
sleep 2
livekit=$(curl -s localhost:17800/status | sed -E 's/.*"livekit_pid":([0-9]+).*/\1/')
lsof -nP -a -p "$stub,$livekit" -i >"$out/ports-idle.txt"

OUT=$out "$bin/lk-spike-loadgen" >"$out/loadgen.out" 2>"$out/loadgen.err"
echo "results in $out"
