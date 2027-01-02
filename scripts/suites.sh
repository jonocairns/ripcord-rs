#!/usr/bin/env bash
# Prints the suites the commits since BASE (default main) need before merge,
# one per line, with the command and where it runs. CI picks its jobs from the
# same map. Commit first: it ignores uncommitted changes.
#   linux        CI
#   windows      CI
#   mac-desktop  scripts/check.sh and scripts/e2e.sh on the Mac
#   mac-ios      scripts/e2e-ios.sh on the Mac
#   android      native build, Gradle tests and emulator on the Mac
#   release      release checks in the CI selector
#   website      static checks in CI, production build on Pages
# The Mac is macbook-pro-4-amp-app and runs trusted code only. For anyone
# else's code, or when it is offline, a full regression on GitHub covers the
# Apple suites only: gh workflow run ci.yml --ref BRANCH
# --names prints only the names.
set -euo pipefail

names=false
[ "${1:-}" = --names ] && { names=true; shift; }
base=$(git merge-base "${1:-main}" HEAD)

linux=false windows=false mac_desktop=false mac_ios=false android=false release=false website=false
all_apps() { linux=true windows=true mac_desktop=true mac_ios=true android=true; }

# Compare the shared workflow outside the two non-platform jobs. Keep changes
# to triggers, shared settings and build jobs on the Linux and Windows path.
app_workflow() {
  git show "$1:.github/workflows/ci.yml" 2>/dev/null | awk '
    /^[^ #]|^  [^ ]/ { skip = /^  (select|website):$/ }
    !skip && NF && !/^#/ { print }
  '
}

# --no-renames lists a move as both paths. No diff at all runs everything.
paths=$(git -c core.quotePath=false diff --no-renames --name-only "$base" HEAD)
[ -n "$paths" ] || { all_apps; website=true; }
# A release merge still runs Linux and Windows unconditionally in CI.
if grep -qxF version.txt <<<"$paths" &&
    python3 "$(dirname "${BASH_SOURCE[0]}")/release-only.py" "$base" <<<"$paths"; then
  release=true
  paths=''
fi
while IFS= read -r path; do
  case "$path" in
    website/* | docs/self-hosting.md | docs/windows-updates.md | .github/workflows/website.yml) website=true ;;
    # The selector tests run on every PR, including when no suite is selected.
    scripts/suites.sh | scripts/suites-test.sh) ;;
    scripts/release-only.py | release-please-config.json | .github/workflows/release-please.yml) release=true ;;
    .github/workflows/ci.yml)
      if ! before=$(app_workflow "$base") || ! after=$(app_workflow HEAD) || [[ $before != "$after" ]]; then
        linux=true windows=true
      fi ;;
    '' | docs/*.md | README.md | PRD.md | AGENTS.md) ;;
    Dockerfile | .dockerignore | scripts/docker-e2e.sh) linux=true ;;
    android/* | scripts/e2e-android.sh) android=true ;;
    ios/* | scripts/e2e-ios.sh) linux=true mac_ios=true ;;
    crates/ffi/*) linux=true mac_ios=true android=true ;;
    crates/server/*) linux=true mac_desktop=true mac_ios=true android=true ;;
    .github/* | scripts/preview/* | scripts/windows/* | scripts/test-windows-installer.ps1 | \
      scripts/desktop-windows.ps1 | scripts/desktop-windows.nsi | scripts/desktop-linux.sh | \
      scripts/cargo-windows.ps1 | crates/desktop/src/media/capture/windows*) linux=true windows=true ;;
    crates/desktop/* | scripts/desktop-app.sh) linux=true windows=true mac_desktop=true ;;
    *) all_apps ;;
  esac
done <<<"$paths"

suite() {
  $1 || return 0
  if $names; then echo "$2"; else printf '%-12s %s\n' "$2" "$3"; fi
}
mac='on macbook-pro-4-amp-app (trusted code only)'
suite $linux linux 'automatic CI: linux, linux-native and linux-docker must all pass'
suite $windows windows 'automatic CI'
suite $mac_desktop mac-desktop "scripts/check.sh && scripts/e2e.sh, RIPCORD_SKIP_DESKTOP unset, $mac"
suite $mac_ios mac-ios "scripts/e2e-ios.sh, RIPCORD_IOS_SHARD unset, $mac"
suite $android android "in android/: ./build-native.sh && ./gradlew :app:testDebugUnitTest :app:assembleDebug; repeat Gradle with -PenableFcm=true, then run emulator checks (see android/README.md), $mac"
suite $release release 'release selection, versions and signing checks in CI'
suite $website website 'in website/: corepack pnpm install --frozen-lockfile --ignore-scripts && corepack pnpm run check && corepack pnpm run build && python3 check-links.py'
