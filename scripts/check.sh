#!/usr/bin/env bash
# Formatting, clippy with warnings as errors, and unit tests for the Rust
# workspace. Run from anywhere; it enters the repo's Nix shell if needed.
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir/.." -c "$0" "$@"
fi

cd "$rust_dir"
# One target dir per checkout: worktrees of this workspace share artifact
# names, so a shared dir makes one worktree build against another's sources.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$(dirname "$rust_dir")")}"

# RIPCORD_SKIP_DESKTOP=1 skips the GPUI desktop crate, which takes about
# 10 GB and many minutes to build. Merges into rust/port run it in full.
exclude=()
[ "${RIPCORD_SKIP_DESKTOP:-}" = 1 ] && exclude=(--exclude ripcord-desktop)

cargo fmt --all --check
cargo clippy --workspace "${exclude[@]}" --all-targets --locked -- -D warnings
cargo test --workspace "${exclude[@]}" --locked
