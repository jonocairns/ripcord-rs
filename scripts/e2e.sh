#!/usr/bin/env bash
# The end-to-end suite. Builds the server and the suite, starts the real
# server three times on free ports (on a fresh data dir, on a copy of the v2.8
# fixture database, and on a fresh data dir with a 3 s WebSocket idle timeout
# for the idle check), runs crates/e2e against them, and cleans up. The
# reconnect scenario starts and restarts a fourth server itself, logging to
# $work/reconnect.log, and the LiveKit restart scenario starts a fifth,
# logging to $work/voice-restart.log. Each server runs the real
# livekit-server through its own supervisor. Exits 0 only when every scenario passes. With --ios,
# it then runs the iOS tests (scripts/e2e-ios.sh), and with --docker the
# Docker image's smoke test (scripts/docker-e2e.sh). Run from anywhere; it
# enters the repo's Nix shell if needed.
set -euo pipefail

ios=false
docker=false
for arg in "$@"; do
  case "$arg" in
    --ios) ios=true ;;
    --docker) docker=true ;;
    *) echo "usage: $0 [--ios] [--docker]" >&2; exit 2 ;;
  esac
done

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir" -c "$0" "$@"
fi

cd "$rust_dir"
# Never inherit an operator's APNs credentials. Only the isolated alert
# scenario enables delivery, to its own loopback receiver.
unset RIPCORD_APNS_TEAM_ID RIPCORD_APNS_KEY_ID RIPCORD_APNS_KEY_PATH RIPCORD_E2E_APNS_PORT
# One target dir per checkout: worktrees of this workspace share artifact
# names, so a shared dir makes one worktree build against another's sources.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$rust_dir")}"
cargo build --locked --features ripcord-client/test-loopback --bin ripcord-server --bin ripcord-e2e --bin ripcord-voice-peer

# Every server supervises its own livekit-server. Share one verified copy of
# the pinned binary across runs, and give each server free media ports.
export RIPCORD_LIVEKIT_BIN="${RIPCORD_LIVEKIT_BIN:-$HOME/.cache/rc-livekit/livekit-server-1.14.0}"
export RIPCORD_RTC_PORT=0

bin="$CARGO_TARGET_DIR/debug"
fixture="$rust_dir/crates/e2e/fixtures/v2.8"
work="$(mktemp -d)"
pids=()

cleanup() {
  local status=$?
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
  # A server that was killed outright leaves its livekit-server running and
  # its pid file behind; a clean stop removes the file.
  for pid_file in "$work"/*/livekit-server.pid; do
    [ -f "$pid_file" ] && kill -KILL "$(cat "$pid_file")" 2>/dev/null || true
  done
  if ! python3 scripts/check-diagnostics.py "$work" "$status"; then
    status=1
  elif [ "$status" -ne 0 ]; then
    for log in "$work"/*.log; do
      [ -f "$log" ] && { echo "--- last lines of $(basename "$log")"; tail -n 20 "$log"; }
    done
  fi
  rm -rf "$work"
  exit "$status"
}
trap cleanup EXIT

# Starts the server on data dir $2 with WebSocket idle timeout $3 (default
# 60 s), logging to $work/$1.*, and sets $url. A fourth argument of 0 turns
# on LiveKit's loopback pprof port, which only the e2e memory check uses.
start_server() {
  local name=$1 data_dir=$2 port=
  RIPCORD_DATA_DIR="$data_dir" RIPCORD_HOST=127.0.0.1 RIPCORD_PORT=0 \
    RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE=1000 RIPCORD_IDLE_TIMEOUT_SECS="${3:-60}" RUST_LOG=trace \
    RIPCORD_LIVEKIT_DEBUG_PORT="${4:-}" \
    "$bin/ripcord-server" >"$work/$name.out" 2>"$work/$name.log" &
  pids+=($!)
  for _ in $(seq 200); do
    port=$(sed -n 's/.*"port":\([0-9][0-9]*\).*/\1/p' "$work/$name.log" | head -n 1)
    if [ -n "$port" ]; then
      url="http://127.0.0.1:$port"
      return
    fi
    kill -0 "${pids[-1]}" 2>/dev/null || { echo "the $name server exited during start" >&2; return 1; }
    sleep 0.1
  done
  echo "the $name server did not start listening" >&2
  return 1
}

idle_timeout_secs=3
mkdir -p "$work/fresh" "$work/fixture" "$work/idle"
if RIPCORD_DATA_DIR="$work/rc-canary-path" RIPCORD_TRUSTED_PROXIES=rc-canary-proxy \
    "$bin/ripcord-server" >"$work/invalid.log" 2>&1; then
  echo "invalid proxy setting accepted" >&2
  exit 1
fi
grep -q 'invalid_config' "$work/invalid.log"
grep -q 'RIPCORD_TRUSTED_PROXIES' "$work/invalid.log"
start_server fresh "$work/fresh" 60 0
fresh_url=$url
for _ in $(seq 100); do
  debug_port=$(sed -n 's/.*"debug_port":\([0-9]*\).*/\1/p' "$work/fresh.log" | head -n 1)
  [ -n "$debug_port" ] && break
  sleep 0.1
done

cp "$fixture/db.sqlite" "$work/fixture/db.sqlite"
# Check the startup sweep before the first periodic sweep can run. A recent
# security record must survive alongside the fixture's existing history.
python3 - "$work/fixture/db.sqlite" <<'PY'
import sqlite3, sys, time
now = int(time.time() * 1000)
with sqlite3.connect(sys.argv[1]) as db:
    db.executemany("INSERT INTO activity_log (id, type, created_at) VALUES (?, ?, ?)", [
        (-1, "SERVER_STARTED", now - 8 * 86400000),
        (-2, "USER_CREATED", now - 31 * 86400000),
        (-3, "USER_CREATED", now - 8 * 86400000),
    ])
PY
start_server fixture "$work/fixture"
fixture_url=$url
python3 - "$work/fixture/db.sqlite" <<'PY'
import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    if db.execute("SELECT id FROM activity_log WHERE id < 0").fetchall() != [(-3,)]:
        sys.exit("startup activity retention failed")
print("PASS  startup activity retention")
PY

start_server idle "$work/idle" "$idle_timeout_secs"
idle_url=$url

[ -n "$debug_port" ] || { echo "the fresh server logged no LiveKit debug port" >&2; exit 1; }
for name in fresh fixture idle; do
  if [ -s "$work/$name.out" ] || grep -Eq 'Secret token:|New password:|rc-owner-' "$work/$name.log"; then
    echo "unexpected $name startup output or credential in logs" >&2
    exit 1
  fi
done

RIPCORD_E2E_URL="$fresh_url" \
  RIPCORD_E2E_FIXTURE_URL="$fixture_url" \
  RIPCORD_E2E_FIXTURE="$fixture/fixture.json" \
  RIPCORD_E2E_IDLE_URL="$idle_url" \
  RIPCORD_E2E_IDLE_TIMEOUT_SECS="$idle_timeout_secs" \
  RIPCORD_E2E_SERVER_BIN="$bin/ripcord-server" \
  RIPCORD_E2E_WORK="$work" \
  RIPCORD_E2E_VOICE_PEER_BIN="$bin/ripcord-voice-peer" \
  RIPCORD_E2E_LIVEKIT_DEBUG_URL="http://127.0.0.1:$debug_port" \
  "$bin/ripcord-e2e" 2>"$work/client-json.log"

# The desktop app's headless GPUI flows against the fresh server, with a
# tone for the mic, and its media session against a bare livekit-server.
# RIPCORD_SKIP_DESKTOP=1 skips them (see check.sh).
if [ "${RIPCORD_SKIP_DESKTOP:-}" != 1 ]; then
  RIPCORD_E2E_URL="$fresh_url" \
    RIPCORD_E2E_SERVER_LOG="$work/fresh.log" \
    RIPCORD_E2E_SERVER_BIN="$bin/ripcord-server" \
    RIPCORD_FAKE_AUDIO=1 cargo test --locked -p ripcord-desktop --features ripcord-client/test-loopback --test flows --test media -- --ignored --test-threads 1
  python3 scripts/check-diagnostics.py --voice "$work/fresh.log" desktop
fi

if $ios; then
  "$rust_dir/scripts/e2e-ios.sh"
fi

if $docker; then
  "$rust_dir/scripts/docker-e2e.sh"
fi
