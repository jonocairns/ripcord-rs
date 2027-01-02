#!/usr/bin/env bash
# The iOS end-to-end tests. Build the app and tests before starting the
# server and media peer. Each CI shard gets a fresh data dir and simulator.
# RIPCORD_IOS_SHARD=all (default) runs voice and rest together. Voice covers
# screen sharing and camera permissions; rest runs everything outside VoiceFlowTests.
# Use push for just the synthetic notification and reconnect checks.
# RIPCORD_IOS_SHARD=camera runs only the two-camera diagnostic. The simulator
# intermittently delivers its first frames late, so normal runs use screen sharing.
# The script seeds the server with crates/e2e's ripcord-ios-fixture (an Owner, a second member,
# a private channel in a second category, and a custom emoji and a post with
# attachments and reactions, behind a proxy the reconnect test can cut), seats
# ripcord-voice-peer in General Voice with a tone, screen and camera, and
# runs the app's unit tests (RipcordTests) and UI tests (RipcordUITests) on
# an iPhone simulator against the server, then cleans up. Xcode's build
# output stays in ios/build. The default simulator is the iPhone 18 Pro
# on iOS 27.2, which the script shuts down when it finishes, so it holds no
# memory afterwards. RIPCORD_IOS_SIMULATOR_ID picks another by UDID and
# leaves it running. RIPCORD_IOS_SCREENSHOT_DIR, when set, is where the
# UI tests save simulator screenshots (sign-in.png, channel-list.png,
# channel-list-unread.png, chat.png, chat-reactions-attachments.png,
# typing.png, members.png, voice-channel.png, and screen-share.png). Run from anywhere; it enters the
# repo's Nix shell if needed.
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir" -c "$0" "$@"
fi

cd "$rust_dir"
camera_test=RipcordUITests/VoiceFlowTests/testBothCamerasAndWatchingAnotherCamera
case "${RIPCORD_IOS_SHARD:-all}" in
  all) filter=(-skip-testing:"$camera_test") ;;
  voice) filter=(-only-testing:RipcordUITests/VoiceFlowTests -skip-testing:"$camera_test") ;;
  rest) filter=(-skip-testing:RipcordUITests/VoiceFlowTests) ;;
  push) filter=(-only-testing:RipcordTests/ReconnectTests -only-testing:RipcordUITests/NotificationFlowTests) ;;
  camera) filter=(-only-testing:"$camera_test") ;;
  *) echo 'RIPCORD_IOS_SHARD must be all, voice, rest, push or camera' >&2; exit 2 ;;
esac

stage() {
  if [ -n "${current_stage:-}" ]; then
    echo "iOS: $current_stage took $((SECONDS - started))s"
  fi
  current_stage=$1
  started=$SECONDS
  echo "iOS: $current_stage"
}

source scripts/target-dir.sh
ios="$rust_dir/ios"
xcodegen=$(PATH="$PATH:/opt/homebrew/bin" command -v xcodegen) || {
  echo "xcodegen is missing: brew install xcodegen" >&2
  exit 1
}

# Xcode runs outside the Nix shell, whose compiler, SDK, and DEVELOPER_DIR
# are macOS-only.
xcode() {
  env -i HOME="$HOME" USER="$USER" TMPDIR="${TMPDIR:-/tmp}" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    DEVELOPER_DIR="$(env -u DEVELOPER_DIR /usr/bin/xcode-select -p)" "$@"
}
devices=$(xcode xcrun simctl list devices available)
simulator="${RIPCORD_IOS_SIMULATOR_ID:-$(awk '/^-- /{ios272 = $0 == "-- iOS 27.2 --"; next}
  ios272 && /^    iPhone 18 Pro \(/{match($0, /\([0-9A-F-]+\)/); print substr($0, RSTART + 1, RLENGTH - 2); exit}' <<<"$devices")}"
[ -n "$simulator" ] || { echo "no iPhone 18 Pro simulator on iOS 27.2" >&2; exit 1; }
# The script owns the default simulator, so it always shuts it down.
shut_down_simulator=true
[ -n "${RIPCORD_IOS_SIMULATOR_ID:-}" ] && shut_down_simulator=false

stage 'build server, fixture and peer'
cargo build --locked --features ripcord-client/test-loopback --bin ripcord-server --bin ripcord-ios-fixture --bin ripcord-voice-peer

# The server supervises the pinned livekit-server on free media ports, as in
# e2e.sh.
export RIPCORD_LIVEKIT_BIN="${RIPCORD_LIVEKIT_BIN:-$HOME/.cache/rc-livekit/livekit-server-1.14.0}"
export RIPCORD_RTC_PORT=0

# The default route can go through a VPN whose address the simulator's ICE
# transport can't reach. Prefer an active Ethernet or Wi-Fi interface in
# macOS network order. Leave the server's fallback alone on hosts without one.
if [ -z "${RIPCORD_RTC_IP:-}${SHARKORD_WEBRTC_IPV4_ANNOUNCED_ADDRESS:-}${SHARKORD_WEBRTC_ANNOUNCED_ADDRESS:-}" ]; then
  while read -r device; do
    if address=$(/usr/sbin/ipconfig getifaddr "$device" 2>/dev/null); then
      export RIPCORD_RTC_IP="$address"
      break
    fi
  done < <(/usr/sbin/scutil --nwi | awk '/^IPv6 /{exit} $1 ~ /^en[0-9]+$/ {print $1}')
fi

# Heavy runs (iOS builds and simulators) across the Rust port's lanes go one
# at a time, so they share swap and disk without exhausting them.
lock="$HOME/.cache/rc-heavy-run.lock"
took_lock=false
work="$(mktemp -d)"
server_pid=
fixture_pid=
peer_pid=
cleanup() {
  local status=$?
  trap - INT TERM
  [ -n "$peer_pid" ] && kill "$peer_pid" 2>/dev/null || true
  [ -n "$fixture_pid" ] && kill "$fixture_pid" 2>/dev/null || true
  [ -n "$server_pid" ] && kill "$server_pid" 2>/dev/null || true
  wait 2>/dev/null || true
  # A server that died outright leaves its livekit-server running.
  [ -f "$work/data/livekit-server.pid" ] && kill -KILL "$(cat "$work/data/livekit-server.pid")" 2>/dev/null || true
  # Before taking the lock, the simulator may be another run's.
  if $took_lock && $shut_down_simulator; then xcode xcrun simctl shutdown "$simulator" >/dev/null 2>&1 || true; fi
  # The heavy work is over, so the next run can start.
  if $took_lock; then rm -rf "$lock"; fi
  if [ "$status" -ne 0 ]; then
    for log in "$work/server.log" "$work/fixture.log" "$work/peer.log"; do
      [ -f "$log" ] && { echo "--- last lines of $(basename "$log")"; tail -n 20 "$log"; }
    done
  fi
  rm -rf "$work"
}
trap cleanup EXIT
# Exiting through a signal runs the EXIT trap too, which releases the lock.
trap 'exit 130' INT
trap 'exit 143' TERM

stage 'wait for heavy-run lock'
mkdir -p "$(dirname "$lock")"
# The owner file names the holder and holds a `pid=<pid>` line. A lock whose
# holder died without releasing it, such as after `kill -9`, is removed.
until mkdir "$lock" 2>/dev/null; do
  holder=$(sed -n 's/^pid=\([0-9][0-9]*\)$/\1/p' "$lock/owner" 2>/dev/null | head -n 1)
  if [ -n "$holder" ] && ! kill -0 "$holder" 2>/dev/null; then
    echo "removing the heavy-run lock of a run that is gone: $(head -n 1 "$lock/owner" 2>/dev/null)" >&2
    rm -rf "$lock"
    continue
  fi
  echo "waiting for the heavy-run lock, held by: $(cat "$lock/owner" 2>/dev/null || echo unknown)" >&2
  sleep 15
done
took_lock=true
printf 'ios e2e-ios.sh %s %s\npid=%s\n' "$$" "$(date)" "$$" >"$lock/owner"

stage 'start simulator'
if $shut_down_simulator; then
  xcode xcrun simctl shutdown "$simulator" >/dev/null 2>&1 || true
  xcode xcrun simctl boot "$simulator"
fi
stage 'build XCFramework'
ios/build-xcframework.sh --e2e
stage 'generate project and build for testing'
# Synthetic frames bypass ReplayKit. Still compile and embed its upload extension.
xcode "$xcodegen" generate --quiet --spec "$ios/screen.yml"
args=(-project "$ios/Ripcord.xcodeproj" -scheme Ripcord -destination "id=$simulator"
  -derivedDataPath "$ios/build/DerivedData"
  -clonedSourcePackagesDirPath "$ios/build/SourcePackages" -quiet)
xcode xcodebuild build-for-testing "${args[@]}"
app="$ios/build/DerivedData/Build/Products/Debug-iphonesimulator/Ripcord.app"
[ -x "$app/PlugIns/Broadcast.appex/Broadcast" ] || { echo 'Ripcord.app is missing the broadcast extension' >&2; exit 1; }
stage 'wait for simulator readiness'
xcode xcrun simctl bootstatus "$simulator" -b >/dev/null

stage 'start server, seed fixture and join peer'
mkdir -p "$work/data"
# Accept synthetic subscriptions, discard pushes without contacting Apple.
unset RIPCORD_APNS_TEAM_ID RIPCORD_APNS_KEY_ID RIPCORD_APNS_KEY_PATH
unset RIPCORD_FCM_KEY_PATH RIPCORD_E2E_FCM_PORT
RIPCORD_DATA_DIR="$work/data" RIPCORD_HOST=127.0.0.1 RIPCORD_PORT=0 RIPCORD_E2E_APNS_PORT=0 \
  RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE=1000 RUST_LOG=info,ripcord_server::voice::livekit=error,livekit=warn \
  "$CARGO_TARGET_DIR/debug/ripcord-server" >"$work/server.out" 2>"$work/server.log" &
server_pid=$!
url=
for _ in $(seq 200); do
  port=$(sed -n 's/.*"port":\([0-9][0-9]*\).*/\1/p' "$work/server.log" | head -n 1)
  [ -n "$port" ] && { url="http://127.0.0.1:$port"; break; }
  kill -0 "$server_pid" 2>/dev/null || { echo "the server exited during start" >&2; exit 1; }
  sleep 0.1
done
[ -n "$url" ] || { echo "the server did not start listening" >&2; exit 1; }

# Share fresh passwords with the fixture and its clients without writing
# them to fixture.out. The fixture prints only identities and the proxy URL.
test_password() { python3 -c 'import secrets; print(secrets.token_hex(16))'; }
owner_password=$(test_password)
peer_password=$(test_password)
visitor_password=$(test_password)
voice_password=$(test_password)
mkdir -p "$work/control"
RIPCORD_OWNER_PASSWORD="$owner_password" RIPCORD_PEER_PASSWORD="$peer_password" \
  RIPCORD_VISITOR_PASSWORD="$visitor_password" RIPCORD_VOICE_PEER_PASSWORD="$voice_password" \
  RIPCORD_E2E_SERVER_BIN="$CARGO_TARGET_DIR/debug/ripcord-server" \
  "$CARGO_TARGET_DIR/debug/ripcord-ios-fixture" "$url" "$work/data" "$work/control" \
  >"$work/fixture.out" 2>"$work/fixture.log" &
fixture_pid=$!
for _ in $(seq 300); do
  grep -q '^RIPCORD_PROXY_URL=' "$work/fixture.out" && break
  kill -0 "$fixture_pid" 2>/dev/null || { echo "the fixture exited during seeding" >&2; exit 1; }
  sleep 0.1
done
grep -q '^RIPCORD_PROXY_URL=' "$work/fixture.out" || { echo "the fixture did not finish seeding" >&2; exit 1; }
fixture_env=()
while IFS= read -r line; do fixture_env+=("TEST_RUNNER_$line"); done <"$work/fixture.out"
python3 scripts/seed-legacy-logins.py "$work/data/db.sqlite"

# The voice peer sits in General Voice for the voice tests, publishing a
# 440 Hz tone, generated screen and camera. Open its command pipe read/write
# so the peer can start before the tests send any mute or unmute commands.
mkfifo "$work/control/voice-peer"
peer_identity=$(sed -n 's/^RIPCORD_VOICE_PEER_IDENTITY=//p' "$work/fixture.out")
"$CARGO_TARGET_DIR/debug/ripcord-voice-peer" --url "$url" --identity "$peer_identity" \
  --password "$voice_password" --channel "General Voice" --size 1280x720 --camera 640x480 \
  <>"$work/control/voice-peer" >"$work/peer.out" 2>"$work/peer.log" &
peer_pid=$!
for _ in $(seq 300); do
  grep -q '"event":"joined"' "$work/peer.out" && break
  kill -0 "$peer_pid" 2>/dev/null || { echo "the voice peer exited before joining" >&2; exit 1; }
  sleep 0.1
done
grep -q '"event":"joined"' "$work/peer.out" || { echo "the voice peer did not join" >&2; exit 1; }

stage "test ${RIPCORD_IOS_SHARD:-all}"
# xcodebuild passes TEST_RUNNER_-prefixed variables to the tests without the
# prefix.
xcode TEST_RUNNER_RIPCORD_SERVER_URL="$url" "${fixture_env[@]}" \
  TEST_RUNNER_RIPCORD_OWNER_PASSWORD="$owner_password" \
  TEST_RUNNER_RIPCORD_PEER_PASSWORD="$peer_password" \
  TEST_RUNNER_RIPCORD_VISITOR_PASSWORD="$visitor_password" \
  TEST_RUNNER_RIPCORD_SYNTHETIC_AUDIO=1 \
  TEST_RUNNER_RIPCORD_SYNTHETIC_CAMERA=1 \
  TEST_RUNNER_RIPCORD_E2E_SERVER_LOG="$work/server.log" \
  TEST_RUNNER_RIPCORD_E2E_PEER_LOG="$work/peer.out" \
  TEST_RUNNER_RIPCORD_CONTROL_DIR="$work/control" \
  TEST_RUNNER_RIPCORD_SCREENSHOT_DIR="${RIPCORD_IOS_SCREENSHOT_DIR:-}" \
  xcodebuild test-without-building "${args[@]}" "${filter[@]}"
if [ "${RIPCORD_IOS_SHARD:-all}" = all ] || [ "$RIPCORD_IOS_SHARD" = voice ]; then
  python3 scripts/check-diagnostics.py --voice "$work/server.log" ios
fi
stage "tests passed against $url"
