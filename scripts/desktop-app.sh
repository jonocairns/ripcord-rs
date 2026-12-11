#!/usr/bin/env bash
# Builds the desktop app into a minimal Ripcord.app and opens it. macOS input
# methods (Japanese, Pinyin) engage only for an app launched from a bundle,
# so run it this way in development too. c4 does the real packaging.
#
#   rust/scripts/desktop-app.sh [--release] [--no-open] [-- env VAR=value ...]
#
# Prints the bundle path. Extra `VAR=value` pairs after `--` are passed to
# the app with `open --env`, such as RIPCORD_DESKTOP_DIR for a scratch session.
# The app's output goes to $CARGO_TARGET_DIR/<profile>/Ripcord.log. A running
# dev instance is quit first: two instances would spend the same refresh
# token and sign each other out.
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir/.." -c "$0" "$@"
fi

cd "$rust_dir"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$(dirname "$rust_dir")")}"

profile=debug
open_app=1
envs=()
while [ $# -gt 0 ]; do
  case "$1" in
    --release) profile=release ;;
    --no-open) open_app=0 ;;
    --) shift; for pair in "$@"; do envs+=(--env "$pair"); done; break ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done

flags=()
[ "$profile" = release ] && flags=(--release)
cargo build --locked "${flags[@]}" -p ripcord-desktop --bin ripcord-desktop

app="$CARGO_TARGET_DIR/$profile/Ripcord.app"
mkdir -p "$app/Contents/MacOS"
cp "$CARGO_TARGET_DIR/$profile/ripcord-desktop" "$app/Contents/MacOS/ripcord-desktop"
cat >"$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>com.ripcord.desktop.dev</string>
  <key>CFBundleName</key><string>Ripcord</string>
  <key>CFBundleExecutable</key><string>ripcord-desktop</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
echo "$app"
if [ "$open_app" = 1 ]; then
  pkill -x ripcord-desktop 2>/dev/null && sleep 1 || true
  # /usr/bin/open, not Nix's: the shell's PATH may shadow it.
  log="$CARGO_TARGET_DIR/$profile/Ripcord.log"
  /usr/bin/open --stdout "$log" --stderr "$log" "${envs[@]}" "$app"
fi
