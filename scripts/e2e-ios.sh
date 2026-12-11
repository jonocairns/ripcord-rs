#!/usr/bin/env bash
# The iOS end-to-end tests. Builds the server, starts it on a fresh data dir,
# builds the XCFramework, generates the Xcode project, and runs the app's
# tests on an iPhone simulator against the server, then cleans up. Xcode's
# build output stays in rust/ios/build. Run from anywhere; it enters the
# repo's Nix shell if needed.
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir/.." -c "$0" "$@"
fi

cd "$rust_dir"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$(dirname "$rust_dir")")}"
ios="$rust_dir/ios"
simulator="${RIPCORD_IOS_SIMULATOR:-platform=iOS Simulator,name=iPhone 17,OS=26.5}"
xcodegen=$(PATH="$PATH:/opt/homebrew/bin" command -v xcodegen) || {
  echo "xcodegen is missing: brew install xcodegen" >&2
  exit 1
}

cargo build --locked --bin ripcord-server
ios/build-xcframework.sh

work="$(mktemp -d)"
server_pid=
cleanup() {
  local status=$?
  [ -n "$server_pid" ] && kill "$server_pid" 2>/dev/null || true
  wait 2>/dev/null || true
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

# Xcode runs outside the Nix shell, whose compiler, SDK, and DEVELOPER_DIR
# are macOS-only. xcodebuild passes TEST_RUNNER_-prefixed variables to the
# tests without the prefix.
xcode() {
  env -i HOME="$HOME" USER="$USER" TMPDIR="${TMPDIR:-/tmp}" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    DEVELOPER_DIR="$(env -u DEVELOPER_DIR /usr/bin/xcode-select -p)" "$@"
}
xcode "$xcodegen" generate --quiet --spec "$ios/project.yml"
xcode TEST_RUNNER_RIPCORD_SERVER_URL="$url" xcodebuild test \
  -project "$ios/Ripcord.xcodeproj" -scheme Ripcord -destination "$simulator" \
  -derivedDataPath "$ios/build/DerivedData" \
  -clonedSourcePackagesDirPath "$ios/build/SourcePackages" \
  -quiet
echo "iOS tests passed against $url"
