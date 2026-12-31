#!/usr/bin/env bash
# Builds the desktop app into Ripcord.app and opens it. macOS input methods
# (Japanese, Pinyin) engage only for an app launched from a bundle, so run it
# this way in development too.
#
#   scripts/desktop-app.sh [--preview] [--release] [--dmg] [--no-open] [-- VAR=value ...]
# --preview uses its own session and optionally embeds RIPCORD_PREVIEW_URL.
#
# A debug build is the dev bundle (com.ripcord.desktop.dev). --release makes
# the release bundle (com.ripcord.desktop): stripped, with the icon, and
# signed ad hoc. --dmg also packs it into Ripcord-<version>.dmg with an
# Applications link and does not open it. Both land in
# $CARGO_TARGET_DIR/<profile>/. See docs/c4-desktop-packaging.md for signing.
#
# Prints the bundle path. Extra `VAR=value` pairs after `--` are passed to
# the app with `open --env`, such as RIPCORD_DESKTOP_DIR for a scratch session.
# The app's output goes to $CARGO_TARGET_DIR/<profile>/Ripcord.log. A running
# instance is quit first: two instances would spend the same refresh token
# and sign each other out.
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir" -c "$0" "$@"
fi

cd "$rust_dir"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$rust_dir")}"

profile=debug
name=Ripcord
icon=icon
open_app=1
dmg=0
prebuilt=0
envs=()
while [ $# -gt 0 ]; do
  case "$1" in
    --preview) name="Ripcord Preview" icon=preview ;;
    --prebuilt) prebuilt=1 ;;
    --release) profile=release ;;
    --dmg) profile=release dmg=1 open_app=0 ;;
    --no-open) open_app=0 ;;
    --) shift; for pair in "$@"; do envs+=(--env "$pair"); done; break ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done

if [ "$icon" = preview ] && [ -n "${RIPCORD_PREVIEW_URL:-}" ]; then
  bash scripts/preview/check-url.sh
fi

if [ "$prebuilt" = 0 ]; then
  flags=()
  [ "$profile" = release ] && flags=(--release)
  if [ "$icon" = preview ]; then flags+=(--features preview); fi
  cargo build --locked "${flags[@]}" -p ripcord-desktop --bin ripcord-desktop
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/desktop/Cargo.toml | head -n 1)
id=com.ripcord.desktop
[ "$profile" = debug ] && id=com.ripcord.desktop.dev
if [ "$icon" = preview ]; then id=io.github.jonocairns.ripcord.preview.desktop; fi
out="$CARGO_TARGET_DIR/$profile"
bin="$out/ripcord-desktop"
app="$out/$name.app"

# build.rs links the media dylib through @rpath, with one rpath to its build
# dir and one to Contents/Frameworks. The bundle keeps only the second.
media_dir=$(otool -l "$bin" | awk '$1 == "path" && $2 ~ /\/out$/ { print $2 }' | head -n 1)
media="$media_dir/libripcordmedia.dylib"
# Preview stages the dylib beside the executable on a different runner.
if [ "$prebuilt" = 1 ]; then media="$out/libripcordmedia.dylib"; fi
[ -f "$media" ] || { echo "no libripcordmedia.dylib next to $bin" >&2; exit 1; }

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/ripcord-desktop"
cp "$media" "$app/Contents/Frameworks/"
cp "$rust_dir/assets/fonts/figtree/OFL.txt" "$app/Contents/Resources/Figtree-LICENSE.txt"
cp "$rust_dir"/assets/voice-filter/*.txt "$app/Contents/Resources/"
# /usr/bin tools, not Nix's cctools: these must match Apple's codesign.
/usr/bin/install_name_tool -delete_rpath "$media_dir" "$app/Contents/MacOS/ripcord-desktop" 2>/dev/null
# The Nix shell links its own libiconv, which other Macs lack. The system's
# has the same compatibility version (7.0.0).
nix_iconv=$(/usr/bin/otool -L "$app/Contents/MacOS/ripcord-desktop" | awk '/\/nix\/store\/.*libiconv/ { print $1 }')
if [ -n "$nix_iconv" ]; then
  /usr/bin/install_name_tool -change "$nix_iconv" /usr/lib/libiconv.2.dylib "$app/Contents/MacOS/ripcord-desktop"
fi
if /usr/bin/otool -L "$app/Contents/MacOS/ripcord-desktop" "$app/Contents/Frameworks/libripcordmedia.dylib" | grep /nix/store; then
  echo "the bundle still links the libraries above from /nix/store" >&2
  exit 1
fi
if [ "$profile" = release ]; then
  /usr/bin/strip -x "$app/Contents/MacOS/ripcord-desktop" "$app/Contents/Frameworks/libripcordmedia.dylib"
fi

if [ "$icon" = preview ] && [ -n "${RIPCORD_PREVIEW_URL:-}" ]; then
  printf '%s\n' "$RIPCORD_PREVIEW_URL" >"$app/Contents/Resources/server.txt"
fi
icon_png="$rust_dir/assets/icons/$icon.png"
iconset="$out/Ripcord.iconset"
rm -rf "$iconset" && mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  /usr/bin/sips -z $size $size "$icon_png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
  /usr/bin/sips -z $((size * 2)) $((size * 2)) "$icon_png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
/usr/bin/iconutil -c icns "$iconset" -o "$app/Contents/Resources/Ripcord.icns"
rm -rf "$iconset"

# LSMinimumSystemVersion matches the deployment target of the binary and of
# capture.swift. Each usage string is what the permission prompt shows.
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$id</string>
  <key>CFBundleName</key><string>$name</string>
  <key>CFBundleDisplayName</key><string>$name</string>
  <key>NSLocalNetworkUsageDescription</key><string>$name connects to the chat and voice server you select on your network.</string>
  <key>CFBundleExecutable</key><string>ripcord-desktop</string>
  <key>CFBundleIconFile</key><string>Ripcord</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.social-networking</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Ripcord uses the microphone so people in your voice channel can hear you.</string>
  <key>NSCameraUsageDescription</key><string>Ripcord uses the camera when you turn on video in a voice channel.</string>
  <key>NSScreenCaptureUsageDescription</key><string>Ripcord records the screen or window you choose to share in a voice channel, with its sound.</string>
</dict>
</plist>
PLIST

# Ad hoc: this Mac has no Developer ID. The dylib first, then the app, so the
# app's seal covers the signed dylib.
/usr/bin/codesign --force --sign - "$app/Contents/Frameworks/libripcordmedia.dylib"
/usr/bin/codesign --force --sign - --identifier "$id" "$app"
echo "$app"

if [ "$dmg" = 1 ]; then
  stage="$out/dmg"
  image="$out/$name-$version.dmg"
  rm -rf "$stage" "$image" && mkdir -p "$stage"
  /usr/bin/ditto "$app" "$stage/$name.app"
  ln -s /Applications "$stage/Applications"
  # hdiutil can run out of space inside the auto-sized volume on hosted Macs.
  # Round the payload up to MiB and leave 64 MiB for filesystem overhead.
  stage_kib=$(/usr/bin/du -Ask "$stage" | awk '{print $1}')
  size_mib=$(( (stage_kib + 1023) / 1024 + 64 ))
  # Keep the native error and retry only image creation, never signing or upload.
  for attempt in 1 2 3; do
    if /usr/bin/hdiutil create -volname "$name" -srcfolder "$stage" -size "${size_mib}m" -format UDZO -ov "$image" >&2; then
      break
    else
      status=$?
    fi
    echo "DMG creation failed (attempt $attempt/3, exit $status)" >&2
    du -sh "$stage" >&2 || true
    df -h "$out" >&2 || true
    rm -f "$image"
    if [ "$attempt" = 3 ]; then exit "$status"; fi
    sleep 5
  done
  rm -rf "$stage"
  echo "$image"
fi

if [ "$open_app" = 1 ]; then
  /usr/bin/osascript -e "if application id \"$id\" is running then tell application id \"$id\" to quit" 2>/dev/null || true
  # /usr/bin/open, not Nix's: the shell's PATH may shadow it.
  log="$out/$name.log"
  /usr/bin/open --stdout "$log" --stderr "$log" "${envs[@]}" "$app"
fi
