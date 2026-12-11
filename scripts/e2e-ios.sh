#!/usr/bin/env bash
# The iOS end-to-end tests. Builds the server, starts it on a fresh data dir,
# builds the XCFramework, generates the Xcode project, and runs the app's
# unit tests (RipcordTests) and UI tests (RipcordUITests) on an iPhone
# simulator against the server, then cleans up, shutting the simulator down
# again if it booted it. Xcode's build output stays in rust/ios/build.
# RIPCORD_IOS_SIMULATOR_ID picks a simulator by UDID; the default is the
# iPhone 17 on iOS 26.5. RIPCORD_IOS_SCREENSHOT_DIR, when set, is where the
# UI tests save simulator screenshots of the sign-in, channel list, and chat
# screens. Run from anywhere; it enters the repo's Nix shell if needed.
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir/.." -c "$0" "$@"
fi

cd "$rust_dir"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$(dirname "$rust_dir")")}"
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
simulator="${RIPCORD_IOS_SIMULATOR_ID:-$(awk '/^-- /{ios265 = $0 == "-- iOS 26.5 --"; next}
  ios265 && /^    iPhone 17 \(/{match($0, /\([0-9A-F-]+\)/); print substr($0, RSTART + 1, RLENGTH - 2); exit}' <<<"$devices")}"
[ -n "$simulator" ] || { echo "no iPhone 17 simulator on iOS 26.5" >&2; exit 1; }

cargo build --locked --bin ripcord-server
ios/build-xcframework.sh

work="$(mktemp -d)"
server_pid=
shut_down_simulator=false
cleanup() {
  local status=$?
  [ -n "$server_pid" ] && kill "$server_pid" 2>/dev/null || true
  wait 2>/dev/null || true
  # xcodebuild usually shuts down a simulator it booted; this covers runs it
  # did not finish.
  if $shut_down_simulator; then xcode xcrun simctl shutdown "$simulator" >/dev/null 2>&1 || true; fi
  if [ "$status" -ne 0 ] && [ -f "$work/server.log" ]; then
    echo "--- last lines of server.log"
    tail -n 20 "$work/server.log"
  fi
  rm -rf "$work"
}
trap cleanup EXIT

mkdir -p "$work/data"
RIPCORD_DATA_DIR="$work/data" RIPCORD_HOST=127.0.0.1 RIPCORD_PORT=0 \
  RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE=1000 RUST_LOG=info \
  "$CARGO_TARGET_DIR/debug/ripcord-server" >"$work/server.out" 2>"$work/server.log" &
server_pid=$!
url=
for _ in $(seq 200); do
  port=$(sed -n 's/.*"addr":"127\.0\.0\.1:\([0-9]*\)".*/\1/p' "$work/server.log" | head -n 1)
  [ -n "$port" ] && { url="http://127.0.0.1:$port"; break; }
  kill -0 "$server_pid" 2>/dev/null || { echo "the server exited during start" >&2; exit 1; }
  sleep 0.1
done
[ -n "$url" ] || { echo "the server did not start listening" >&2; exit 1; }

[[ "$(xcode xcrun simctl list devices)" == *"$simulator) (Booted)"* ]] || shut_down_simulator=true
# xcodebuild passes TEST_RUNNER_-prefixed variables to the tests without the
# prefix.
xcode "$xcodegen" generate --quiet --spec "$ios/project.yml"
xcode TEST_RUNNER_RIPCORD_SERVER_URL="$url" \
  TEST_RUNNER_RIPCORD_SCREENSHOT_DIR="${RIPCORD_IOS_SCREENSHOT_DIR:-}" xcodebuild test \
  -project "$ios/Ripcord.xcodeproj" -scheme Ripcord -destination "id=$simulator" \
  -derivedDataPath "$ios/build/DerivedData" \
  -clonedSourcePackagesDirPath "$ios/build/SourcePackages" \
  -quiet
echo "iOS tests passed against $url"
