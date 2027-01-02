#!/usr/bin/env bash
# Build the API 34+ arm64-v8a library and its Kotlin bindings before Gradle.
# Only build/debug/jniLibs allows HTTP loopback for adb reverse tests.
# --bindings-only uses the host rlib and needs no Android SDK or NDK.
set -euo pipefail

android_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$(dirname "$android_dir")"
case "$*" in
  ""|--release) profile=release; native_flags=(--release) ;;
  --debug) profile=debug; native_flags=(--features ripcord-client/test-loopback) ;;
  --bindings-only) profile= ;;
  *) echo "usage: $0 [--release|--debug|--bindings-only]" >&2; exit 2 ;;
esac
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop -c "$android_dir/build-native.sh" "$@"
fi

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$PWD")}"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_RELEASE_DEBUG=0
build="$android_dir/build"
flags=(--locked -p ripcord-ffi)
if [ -n "$profile" ]; then
  case "$(uname -s)" in
    Darwin) host=darwin-x86_64; sdk="$HOME/Library/Android/sdk" ;;
    Linux) host=linux-x86_64; sdk="$HOME/Android/Sdk" ;;
    *) echo "Android builds require macOS or Linux." >&2; exit 1 ;;
  esac
  sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$sdk}}"
  ndk="${ANDROID_NDK_HOME:-$sdk/ndk/27.1.12297006}"
  bin="$ndk/toolchains/llvm/prebuilt/$host/bin"
  target=aarch64-linux-android
  clang="$bin/${target}34-clang"
  if [ ! -x "$clang" ]; then
    echo "Missing $clang. Install NDK 27.1.12297006 or set ANDROID_NDK_HOME." >&2
    exit 1
  fi
  # Cross-compile aws-lc with the NDK, leaving host tools in Nix.
  export CC_aarch64_linux_android="$clang" CXX_aarch64_linux_android="$clang++"
  export AR_aarch64_linux_android="$bin/llvm-ar"
  export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$clang"
  rustup target add "$target"
  # NDK r27 needs explicit 16 KiB ELF alignment for newer Android devices.
  cargo rustc "${flags[@]}" --lib --crate-type cdylib --target "$target" "${native_flags[@]}" \
    -- -C link-arg=-Wl,-soname,libripcord_ffi.so,-z,max-page-size=16384,-z,common-page-size=16384
  library="$CARGO_TARGET_DIR/$target/$profile/libripcord_ffi.so"
  mkdir -p "$build/$profile/jniLibs/arm64-v8a"
  cp "$library" "$build/$profile/jniLibs/arm64-v8a/"
else
  flags+=(--lib)
  library="$CARGO_TARGET_DIR/debug/libripcord_ffi.rlib"
fi

cargo build "${flags[@]}" --features bindgen --bin uniffi-bindgen
"$CARGO_TARGET_DIR/debug/uniffi-bindgen" generate --language kotlin --no-format \
  --metadata-no-deps --out-dir "$build/generated/kotlin" "$library"
