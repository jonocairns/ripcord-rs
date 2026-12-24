#!/usr/bin/env bash
# Release Please's tagging action scans all pending PRs on live main. Publish
# only the checked-out merge, even if another PR or its title changed during CI.
set -euo pipefail
repo="repos/$GITHUB_REPOSITORY"
context=$(bash scripts/preview/release-context.sh)
read -r state number <<<"$context"
[[ $number =~ ^[0-9]+$ ]]
version=$(cat version.txt)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
gh api "$repo/contents/version.txt?ref=main" --jq .content | base64 -d | cmp - version.txt
tag=v$version
ref=$(gh api "$repo/git/matching-refs/tags/$tag" | jq -r --arg ref "refs/tags/$tag" '.[] | select(.ref == $ref) | .object.sha')
if [[ -z $ref && $state == pending ]]; then
  notes=$(awk '/^## [0-9\[]/ { if (found) exit; found=1 } found' CHANGELOG.md)
  [[ $notes == "## $version "* || $notes == "## [$version]("* ]]
  gh api "$repo/releases" -f tag_name="$tag" -f target_commitish="$GITHUB_SHA" \
    -f name="$tag" -f body="$notes" --jq .html_url
else
  test "$ref" = "$GITHUB_SHA"
fi
test "$(bash scripts/preview/release-sha.sh)" = "$GITHUB_SHA"

# Add first so a transient failure never leaves the PR without either label.
if [[ $state == pending ]]; then
  labels="$repo/issues/$number/labels"
  gh api "$labels" -f 'labels[]=autorelease: tagged' --silent
  gh api -X DELETE "$labels/autorelease%3A%20pending" --silent
fi
