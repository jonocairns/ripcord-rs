#!/usr/bin/env bash
# Start a disposable server for the debug app on a running emulator. Set
# ANDROID_SERIAL to wait for a specific emulator, RIPCORD_ANDROID_PORT to
# change its port (default 4991). Ctrl-C removes the reverse mapping, passwords
# and data. RIPCORD_ANDROID_BIN_DIR can point at trusted debug binaries built
# with the command below from this checkout.
#
# In the app, enter the printed URL and sign in with RIPCORD_OWNER_IDENTITY
# from fixture.out and the contents of owner.password. Send in General Text,
# open gallery for attachments/reactions, then join Tone in General Voice.
# peer.out reports published tracks and frames received from the app. Touch
# control/proxy-down or control/rtc-down to interrupt chat + voice or just
# voice signalling, then remove the file to reconnect.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin=${RIPCORD_ANDROID_BIN_DIR:-}
if [ -z "$bin" ] && [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop -c scripts/e2e-android.sh
fi
command -v adb >/dev/null || { echo 'Add Android SDK platform-tools to PATH' >&2; exit 1; }
serial=${ANDROID_SERIAL:-$(adb -e get-serialno)}
[[ $serial == emulator-* ]] || { echo 'Select a running Android emulator with ANDROID_SERIAL' >&2; exit 1; }
device_port=${RIPCORD_ANDROID_PORT:-4991}
[[ $device_port =~ ^[1-9][0-9]{0,4}$ && $device_port -le 65535 ]] || { echo 'Invalid Android port' >&2; exit 1; }
if [ -z "$bin" ]; then
  source scripts/target-dir.sh
  cargo build --locked --features ripcord-client/test-loopback \
    --bin ripcord-server --bin ripcord-ios-fixture --bin ripcord-voice-peer
  bin=$CARGO_TARGET_DIR/debug
fi

umask 077
work=$(mktemp -d)
reversed=false
cleanup() {
  trap - INT TERM
  if $reversed && adb -s "$serial" reverse --list | grep -q " tcp:$device_port tcp:$proxy_port\$"; then
    adb -s "$serial" reverse --remove "tcp:$device_port" || true
  fi
  for pid in ${peer_pid:-} ${fixture_pid:-} ${server_pid:-}; do
    kill "$pid" 2>/dev/null || true
  done
  wait 2>/dev/null || true
  # The server normally stops LiveKit itself, except after a crash.
  if [ -f "$work/data/livekit-server.pid" ]; then
    pid=$(cat "$work/data/livekit-server.pid")
    if ps -p "$pid" -o comm= | grep -q livekit-server; then kill -KILL "$pid" || true; fi
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

wait_for() {
  local pid=$1 file=$2 pattern=$3
  for _ in $(seq 300); do
    kill -0 "$pid" 2>/dev/null || break
    if [ -f "$file" ] && grep -q "$pattern" "$file"; then return 0; fi
    sleep 0.1
  done
  echo "${file##*/} did not report $pattern" >&2
  return 1
}

# adb reverse handles HTTP and WebSockets. ICE needs a reachable address
# for the media itself; prefer Wi-Fi/Ethernet over a Mac's VPN interface.
if [ "$(uname)" = Darwin ] && [ -z "${RIPCORD_RTC_IP:-}" ]; then
  while read -r device; do
    if address=$(/usr/sbin/ipconfig getifaddr "$device" 2>/dev/null); then
      export RIPCORD_RTC_IP="$address"
      break
    fi
  done < <(/usr/sbin/scutil --nwi | awk '/^IPv6 /{exit} $1 ~ /^en[0-9]+$/ {print $1}')
fi
unset RIPCORD_APNS_TEAM_ID RIPCORD_APNS_KEY_ID RIPCORD_APNS_KEY_PATH RIPCORD_E2E_APNS_PORT
unset RIPCORD_FCM_KEY_PATH RIPCORD_E2E_FCM_PORT
mkdir "$work/data" "$work/control"
echo "Android fixture directory: $work"
RIPCORD_DATA_DIR="$work/data" RIPCORD_HOST=127.0.0.1 RIPCORD_PORT="${PORT:-0}" \
  RIPCORD_RTC_PORT=0 RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE=1000 \
  RIPCORD_LIVEKIT_BIN="${RIPCORD_LIVEKIT_BIN:-$HOME/.cache/rc-livekit/livekit-server-1.14.0}" \
  RUST_LOG=info,ripcord_server::voice::livekit=error,livekit=warn \
  "$bin/ripcord-server" >"$work/server.out" 2>"$work/server.log" &
server_pid=$!
wait_for "$server_pid" "$work/server.log" '"message":"listening"'
port=$(sed -n '/"message":"listening"/s/.*"port":\([0-9][0-9]*\).*/\1/p' "$work/server.log")
url="http://127.0.0.1:$port"

for role in owner peer visitor; do
  python3 -c 'import secrets; print(secrets.token_hex(16))' >"$work/$role.password"
done
voice_password=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
RIPCORD_OWNER_PASSWORD="$(cat "$work/owner.password")" RIPCORD_PEER_PASSWORD="$(cat "$work/peer.password")" \
  RIPCORD_VISITOR_PASSWORD="$(cat "$work/visitor.password")" RIPCORD_VOICE_PEER_PASSWORD="$voice_password" \
  RIPCORD_E2E_SERVER_BIN="$bin/ripcord-server" \
  "$bin/ripcord-ios-fixture" "$url" "$work/data" "$work/control" >"$work/fixture.out" 2>"$work/fixture.log" &
fixture_pid=$!
wait_for "$fixture_pid" "$work/fixture.out" '^RIPCORD_PROXY_URL='
proxy_port=$(sed -n 's/^RIPCORD_PROXY_URL=http:\/\/127\.0\.0\.1://p' "$work/fixture.out")
identity=$(sed -n 's/^RIPCORD_VOICE_PEER_IDENTITY=//p' "$work/fixture.out")

mkfifo "$work/control/voice-peer"
RIPCORD_VOICE_PEER_PASSWORD="$voice_password" "$bin/ripcord-voice-peer" \
  --url "$url" --identity "$identity" --channel 'General Voice' --size 1280x720 --camera 640x480 \
  <>"$work/control/voice-peer" >"$work/peer.out" 2>"$work/peer.log" &
peer_pid=$!
# 'joined' precedes the LiveKit connection. Stats start after publication.
wait_for "$peer_pid" "$work/peer.out" '"event":"stats"'

echo "Server seeded, waiting for $serial"
while kill -0 "$server_pid" && kill -0 "$fixture_pid" && kill -0 "$peer_pid"; do
  if ! $reversed && [ "$(adb -s "$serial" shell getprop sys.boot_completed 2>/dev/null)" = 1 ]; then
    adb -s "$serial" reverse --no-rebind "tcp:$device_port" "tcp:$proxy_port"
    reversed=true
    # Keep stdin open while nc reads the response; EOF can close the socket.
    if ! { printf 'GET /healthz HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n'; sleep 1; } | \
      adb -s "$serial" shell -T toybox nc -w 5 127.0.0.1 "$device_port" | grep -q '"status":"ok"'; then
      echo "Could not reach the fixture from $serial on port $device_port" >&2
      exit 1
    fi
    echo "$serial ready: http://127.0.0.1:$device_port (Ctrl-C to stop)"
  fi
  sleep 2
done
echo 'Android fixture exited unexpectedly' >&2
exit 1
