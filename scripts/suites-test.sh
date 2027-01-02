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
every='linux windows mac-desktop mac-ios android'
expect '' docs/plan.md AGENTS.md
expect '' docs/website.md docs/preview.md
expect '' scripts/suites.sh scripts/suites-test.sh
expect 'release' scripts/release-only.py
expect 'release' release-please-config.json
expect 'release' .github/workflows/release-please.yml
expect 'release website' release-please-config.json scripts/suites.sh website/src/pages/index.astro
expect 'website' website/src/pages/index.astro
expect 'website' .github/workflows/website.yml
expect 'website' docs/self-hosting.md
expect 'website' docs/windows-updates.md docs/theme.md
expect 'linux mac-desktop mac-ios android website' crates/server/src/files.rs website/src/pages/index.astro
expect 'linux website' Dockerfile docs/self-hosting.md
expect "$every website" Cargo.lock website/pnpm-lock.yaml
expect 'linux' Dockerfile
expect 'linux mac-ios' ios/Ripcord/ChatView.swift docs/theme.md
expect 'android' android/app/build.gradle.kts
expect 'android' scripts/e2e-android.sh
expect 'linux mac-ios android' crates/ffi/src/lib.rs
expect 'linux mac-desktop mac-ios android' crates/server/src/files.rs
expect 'linux windows mac-desktop' crates/desktop/src/chat.rs
expect 'linux windows' crates/desktop/src/media/capture/windows/audio.rs
expect 'linux windows' scripts/cargo-windows.ps1
expect "$every" scripts/cargo-windows.ps1 crates/server/src/files.rs
expect 'linux windows' .github/workflows/ci.yml
expect 'linux windows' .github/workflows/preview.yml
expect "$every" crates/client/src/connection.rs
expect "$every" crates/protocol/src/event.rs
expect "$every" Cargo.lock
expect "$every" something/new
expect 'linux windows mac-desktop mac-ios' ios/Ripcord/ChatView.swift crates/desktop/src/chat.rs

# Release Please bumps only workspace packages, even when a dependency has
# the same version. Check the committed diff, not the working tree.
git switch -qc versions main
mkdir ios
printf '[workspace]\nmembers = ["crates/server"]\n' >Cargo.toml
release_files() {
  echo "$1" >version.txt
  printf '{".":"%s"}\n' "$1" >.release-please-manifest.json
  printf '[package]\nname = "ripcord-server"\nversion = "%s"\n[dependencies]\nother = "1.0.0"\n' "$1" >crates/server/Cargo.toml
  printf '[[package]]\nname = "ripcord-server"\nversion = "%s"\n\n[[package]]\nname = "other"\nversion = "1.0.0"\nsource = "registry"\n' "$1" >Cargo.lock
  printf '        MARKETING_VERSION: %s # x-release-please-version\n' "$1" "$1" >ios/preview.yml
}
release_files 1.0.0
printf '# Changelog\n\n## 1.0.0 (date)\nOld notes\n' >CHANGELOG.md
git add . && git commit -qm versions
git switch -qc release
release_files 1.1.0
printf '# Changelog\n\n## [1.1.0](link) (date)\n\nNew notes\n\n## 1.0.0 (date)\nOld notes\n' >CHANGELOG.md
git commit -qam release
echo 'uncommitted' >>Cargo.lock
[ "$(bash "$script" --names HEAD^1)" = release ]
git restore Cargo.lock
for path in Cargo.lock crates/server/Cargo.toml ios/preview.yml CHANGELOG.md crates/server/src/moved.rs; do
  git switch -qc mixed release
  case "$path" in
    Cargo.lock | */Cargo.toml) sed -i.bak 's/1\.0\.0/1.1.0/' "$path" ;;
    CHANGELOG.md) sed -i.bak 's/1\.1\.0/1.2.0/' "$path" ;;
    *) echo change >>"$path" ;;
  esac
  git commit -qam mixed
  [ "$(bash "$script" --names versions | xargs)" = "$every" ] || { echo "Missed $path" >&2; exit 1; }
  git switch -q release && git branch -qD mixed
done

# Editing selection must not disable checks for edits to the actual build jobs.
git switch -qc workflow main
mkdir -p .github/workflows
workflow=.github/workflows/ci.yml
printf 'jobs:\n  select:\n    runs-on: ubuntu-22.04\n  linux:\n    runs-on: ubuntu-22.04\n' >"$workflow"
git add . && git commit -qm workflow
printf 'jobs:\n  select:\n    runs-on: ubuntu-24.04\n  website:\n    uses: ./.github/workflows/website.yml\n  linux:\n    runs-on: ubuntu-22.04\n' >"$workflow"
git commit -qam selection
[ -z "$(bash "$script" --names HEAD^1)" ]
echo '    timeout-minutes: 90' >>"$workflow"
git commit -qam build
[ "$(bash "$script" --names HEAD~2 | xargs)" = 'linux windows' ]
git switch -q main

# No diff runs everything, and a move counts as both paths.
[ "$(bash "$script" --names | xargs)" = "$every website" ]
git switch -qc change
mkdir docs
git mv crates/server/src/moved.rs docs/moved.md
git commit -qm move
[ "$(bash "$script" --names | xargs)" = 'linux mac-desktop mac-ios android' ]
mkdir website
git mv docs/moved.md website/moved.md
git commit -qm 'move to website'
[ "$(bash "$script" --names | xargs)" = 'linux mac-desktop mac-ios android website' ]
echo 'Suite selection checks passed'
