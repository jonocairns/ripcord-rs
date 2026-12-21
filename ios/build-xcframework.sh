#!/usr/bin/env bash
# Builds ripcord-ffi as a release static library for the iOS Simulator on
# arm64 (add --device for iOS devices too), generates its Swift bindings, and
# assembles them under ios/build:
#
#   build/RipcordFFI.xcframework   the static library, C header, and modulemap
#   build/generated/ripcord.swift  the Swift API, compiled into the app target
#
# Run from anywhere; it enters the repo's Nix shell if needed.
set -euo pipefail

ios_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
rust_dir="$(dirname "$ios_dir")"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir" -c "$0" "$@"
fi

targets=(aarch64-apple-ios-sim)
flags=(--locked --release -p ripcord-ffi)
case "${1:-}" in
  "") ;;
  --device) targets+=(aarch64-apple-ios) ;;
  --e2e) flags+=(--features ripcord-client/test-loopback) ;;
  *) echo "usage: $0 [--device|--e2e]" >&2; exit 2 ;;
esac

cd "$rust_dir"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$rust_dir")}"
build="$ios_dir/build"

# The Nix shell points DEVELOPER_DIR, SDKROOT, and xcrun at a macOS-only SDK,
# so the iOS targets' C code (ring, aws-lc) compiles with Xcode's clang, and
# cc-rs finds the iOS SDKs through an xcrun that asks Xcode. Host build
# scripts keep Nix's compiler and macOS SDK.
xcode_dir="$(env -u DEVELOPER_DIR /usr/bin/xcode-select -p)"
mkdir -p "$build/bin"
printf '#!/bin/sh\nDEVELOPER_DIR="%s" exec /usr/bin/xcrun "$@"\n' "$xcode_dir" >"$build/bin/xcrun"
chmod +x "$build/bin/xcrun"
export PATH="$build/bin:$PATH"
export IPHONEOS_DEPLOYMENT_TARGET=17.0

libraries=()
for target in "${targets[@]}"; do
  case "$target" in
    aarch64-apple-ios-sim) sdk=iphonesimulator ;;
    aarch64-apple-ios) sdk=iphoneos ;;
  esac
  var="${target//-/_}"
  export "CC_$var=$(xcrun --sdk "$sdk" -f clang)"
  export "CXX_$var=$(xcrun --sdk "$sdk" -f clang++)"
  export "AR_$var=$(xcrun --sdk "$sdk" -f ar)"
  export "CFLAGS_$var=-isysroot $(xcrun --sdk "$sdk" --show-sdk-path)"
  rustup target add "$target" >/dev/null
  cargo rustc "${flags[@]}" --lib --crate-type staticlib --target "$target"
  libraries+=("$CARGO_TARGET_DIR/$target/release/libripcord_ffi.a")
done

cargo build --locked -p ripcord-ffi --features bindgen --bin uniffi-bindgen-swift
bindgen="$CARGO_TARGET_DIR/debug/uniffi-bindgen-swift"
rm -rf "$build/generated" "$build/headers" "$build/RipcordFFI.xcframework"
"$bindgen" "${libraries[0]}" "$build/generated" --swift-sources
"$bindgen" "${libraries[0]}" "$build/headers" --headers
# ripcord.swift imports the C declarations as `ripcordFFI`. Xcode puts a
# library XCFramework's headers on the include path, so a plain module map
# there makes the module importable.
"$bindgen" "${libraries[0]}" "$build/headers" --modulemap --module-name ripcordFFI --modulemap-filename module.modulemap

args=()
for library in "${libraries[@]}"; do args+=(-library "$library" -headers "$build/headers"); done
env -i HOME="$HOME" PATH=/usr/bin:/bin DEVELOPER_DIR="$xcode_dir" \
  xcodebuild -create-xcframework "${args[@]}" -output "$build/RipcordFFI.xcframework" >/dev/null
echo "built $build/RipcordFFI.xcframework and $build/generated"
