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

# The static download page follows Windows promotions, not Preview tags.
# Keep the updater on the versioned installer and switch its feed last.
stable=Ripcord-windows-x64-setup.exe
cp "dist/$file" "dist/$stable"
(cd dist && sha256sum "$stable" > "$stable.sha256")
gh release upload windows-stable "dist/$stable" "dist/$stable.sha256" --clobber
for asset in "$stable" "$stable.sha256"; do
  gh release download windows-stable --pattern "$asset" --output - | cmp - "dist/$asset"
done
test "$(bash scripts/preview/release-sha.sh)" = "$SHA"
gh release upload windows-stable dist/windows-x64.json --clobber
