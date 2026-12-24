#!/usr/bin/env bash
# A version file change alone (including initial setup) never authorizes a release.
set -euo pipefail
gh api "repos/$GITHUB_REPOSITORY/commits/$GITHUB_SHA/pulls" | jq -er \
  --arg sha "$GITHUB_SHA" --arg bot "$RELEASE_BOT_USER_ID" '
  map(select(.merged_at != null and .merge_commit_sha == $sha and .base.ref == "main" and
    .base.repo.id == 1493314007 and .head.repo.id == .base.repo.id and
    .head.ref == "release-please--branches--main")) |
  if length == 0 then "release=none"
  elif length != 1 or .[0].user.type != "Bot" or (.[0].user.id | tostring) != $bot then
    error("Unexpected release PR author or ambiguous merge")
  elif any(.[0].labels[]; .name == "autorelease: tagged") then "release=tagged"
  elif any(.[0].labels[]; .name == "autorelease: pending") then "release=pending"
  else error("Expected a pending or tagged release PR") end' >> "$GITHUB_OUTPUT"
