#!/usr/bin/env bash
# Checks scripts/suites.sh against changes in a disposable repository.
set -euo pipefail
script="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/suites.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
git init -q -b main
git config user.name test
git config user.email test@example.org
git config commit.gpgsign false
mkdir -p crates/server/src
echo a >crates/server/src/moved.rs
git add . && git commit -qm base

# expect "SUITES" PATH...: the suites for a change that touches just PATHs.
expect() {
  local want=$1 got
  shift
  git switch -qc change main
  for path in "$@"; do
    mkdir -p "$(dirname "$path")"
    echo change >>"$path"
  done
  git add . && git commit -qm change
  got=$(bash "$script" --names | xargs)
  git switch -q main && git branch -qD change
  [ "$got" = "$want" ] || { echo "$*: expected '$want', got '$got'" >&2; exit 1; }
}
every='linux windows mac-desktop mac-ios'
expect '' docs/plan.md AGENTS.md
expect '' docs/website.md docs/preview.md
expect 'website' website/src/pages/index.astro
expect 'website' .github/workflows/website.yml
expect 'website' docs/self-hosting.md
expect 'website' docs/windows-updates.md docs/theme.md
expect 'linux mac-desktop mac-ios website' crates/server/src/files.rs website/src/pages/index.astro
expect 'linux website' Dockerfile docs/self-hosting.md
expect "$every website" Cargo.lock website/package-lock.json
expect 'linux' Dockerfile
expect 'linux mac-ios' ios/Ripcord/ChatView.swift docs/theme.md
expect 'linux mac-ios' crates/ffi/src/lib.rs
expect 'linux mac-desktop mac-ios' crates/server/src/files.rs
expect 'linux windows mac-desktop' crates/desktop/src/chat.rs
expect 'linux windows' crates/desktop/src/media/capture/windows/audio.rs
expect 'linux windows' .github/workflows/ci.yml
expect "$every" crates/client/src/connection.rs
expect "$every" crates/protocol/src/event.rs
expect "$every" Cargo.lock
expect "$every" something/new
expect "$every" ios/Ripcord/ChatView.swift crates/desktop/src/chat.rs

# No diff runs everything, and a move counts as both paths.
[ "$(bash "$script" --names | xargs)" = "$every website" ]
git switch -qc change
mkdir docs
git mv crates/server/src/moved.rs docs/moved.md
git commit -qm move
[ "$(bash "$script" --names | xargs)" = 'linux mac-desktop mac-ios' ]
mkdir website
git mv docs/moved.md website/moved.md
git commit -qm 'move to website'
[ "$(bash "$script" --names | xargs)" = 'linux mac-desktop mac-ios website' ]
echo 'Suite selection checks passed'
