#!/usr/bin/env bash
# Prints the suites the commits since BASE (default main) need before merge,
# one per line, with the command and where it runs. CI picks its jobs from the
# same map. Commit first: it ignores uncommitted changes.
#   linux        CI
#   windows      CI
#   mac-desktop  scripts/check.sh and scripts/e2e.sh on the Mac
#   mac-ios      scripts/e2e-ios.sh on the Mac
#   website      static checks in CI, production build on Pages
# The Mac is macbook-pro-4-amp-app and runs trusted code only. For anyone
# else's code, or when it is offline, a full regression on GitHub covers both
# Mac suites: gh workflow run ci.yml --ref BRANCH
# --names prints only the names.
set -euo pipefail

names=false
[ "${1:-}" = --names ] && { names=true; shift; }
base=$(git merge-base "${1:-main}" HEAD)

linux=false windows=false mac_desktop=false mac_ios=false website=false
all_apps() { linux=true windows=true mac_desktop=true mac_ios=true; }

# --no-renames lists a move as both paths. No diff at all runs everything.
paths=$(git -c core.quotePath=false diff --no-renames --name-only "$base" HEAD)
[ -n "$paths" ] || { all_apps; website=true; }
while IFS= read -r path; do
  case "$path" in
    website/* | docs/self-hosting.md | docs/windows-updates.md | .github/workflows/website.yml) website=true ;;
    '' | docs/*.md | README.md | PRD.md | AGENTS.md) ;;
    Dockerfile | .dockerignore | scripts/docker-e2e.sh) linux=true ;;
    ios/* | scripts/e2e-ios.sh | crates/ffi/*) linux=true mac_ios=true ;;
    # Both Apple clients run against the server.
    crates/server/*) linux=true mac_desktop=true mac_ios=true ;;
    .github/* | scripts/preview/* | scripts/windows/* | scripts/test-windows-installer.ps1 | \
      scripts/desktop-windows.ps1 | scripts/desktop-windows.nsi | scripts/desktop-linux.sh | \
      crates/desktop/src/media/capture/windows*) linux=true windows=true ;;
    crates/desktop/* | scripts/desktop-app.sh) linux=true windows=true mac_desktop=true ;;
    *) all_apps ;;
  esac
done <<<"$paths"

suite() {
  $1 || return 0
  if $names; then echo "$2"; else printf '%-12s %s\n' "$2" "$3"; fi
}
mac='on macbook-pro-4-amp-app (trusted code only)'
suite $linux linux 'automatic CI'
suite $windows windows 'automatic CI'
suite $mac_desktop mac-desktop "scripts/check.sh && scripts/e2e.sh, RIPCORD_SKIP_DESKTOP unset, $mac"
suite $mac_ios mac-ios "scripts/e2e-ios.sh, RIPCORD_IOS_SHARD unset, $mac"
suite $website website 'in website/: npm ci && npm run check && npm run build && python3 check-links.py'
