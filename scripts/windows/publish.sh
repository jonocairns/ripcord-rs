#!/usr/bin/env bash
# The rolling release is created once by the owner. Never point clients at
# /latest: publishing release notes for Preview also advances that URL.
set -euo pipefail
version=$(cat version.txt)
tag=v$version
file=Ripcord-$version-windows-x64-setup.exe
test "$(bash scripts/preview/release-sha.sh)" = "$SHA"
gh release view windows-stable --json isDraft,isPrerelease | jq -e '.isPrerelease and (.isDraft | not)' >/dev/null

# A retry after a failed feed switch may reuse the same artifact, but never
# overwrite a versioned installer that clients already trust.
assets=$(gh release view "$tag" --json assets --jq '.assets[].name')
if ! grep -Fxq "$file" <<<"$assets"; then
  gh release upload "$tag" "dist/$file"
fi
gh release download "$tag" --pattern "$file" --output - | cmp - "dist/$file"
test "$(bash scripts/preview/release-sha.sh)" = "$SHA"
gh release upload windows-stable dist/windows-x64.json --clobber
