#!/usr/bin/env bash
# Recheck the release tag or manual dispatch base immediately before upload.
set -euo pipefail
case $GITHUB_EVENT_NAME in
  push) test "$(bash scripts/preview/release-sha.sh)" = "$GITHUB_SHA" ;;
  workflow_dispatch)
    test "$GITHUB_REPOSITORY" = jonocairns/ripcord-rs
    test "$GITHUB_REF" = refs/heads/main
    test "$GITHUB_ACTOR" = jonocairns
    test "$GITHUB_TRIGGERING_ACTOR" = jonocairns
    test "$(gh api "repos/$GITHUB_REPOSITORY/git/ref/heads/main" --jq .object.sha)" = "$GITHUB_SHA" ;;
  *) exit 1 ;;
esac
