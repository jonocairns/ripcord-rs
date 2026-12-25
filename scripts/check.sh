#!/usr/bin/env bash
# Formatting, clippy with warnings as errors, and unit tests for the Rust
# workspace. Run from anywhere; it enters the repo's Nix shell if needed.
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir" -c "$0" "$@"
fi

cd "$rust_dir"
source scripts/target-dir.sh

# RIPCORD_SKIP_DESKTOP=1 skips the GPUI desktop crate, which takes about
# 10 GB and many minutes to build. Leave it unset for desktop checks.
exclude=()
[ "${RIPCORD_SKIP_DESKTOP:-}" = 1 ] && exclude=(--exclude ripcord-desktop)

python3 scripts/check-text.py
cargo fmt --all --check
cargo clippy --workspace "${exclude[@]}" --all-targets --locked -- -D warnings
cargo test --workspace "${exclude[@]}" --locked
