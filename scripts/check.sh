#!/usr/bin/env bash
# Formatting, clippy with warnings as errors, and unit tests for the Rust
# workspace. Run from anywhere; it enters the repo's Nix shell if needed.
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir/.." -c "$0" "$@"
fi

cd "$rust_dir"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/server}"

cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
