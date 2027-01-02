#!/usr/bin/env bash
# Never check out a PR's build scripts, project settings or dependencies on the signing runner.
set -euo pipefail
test "$GITHUB_EVENT_NAME" = workflow_dispatch
bash scripts/preview/ios-authorized.sh
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
if [[ -z ${SWIFT_SHA:-} ]]; then exit 0; fi
[[ $SWIFT_SHA =~ ^[a-f0-9]{40}$ ]] || { echo 'Expected a full commit SHA' >&2; exit 1; }
gh api "repos/$GITHUB_REPOSITORY/commits/$SWIFT_SHA/pulls" | jq -e \
  --arg sha "$SWIFT_SHA" --arg repo "$GITHUB_REPOSITORY" '
  any(.[]; .state == "open" and .user.login == "jonocairns" and .base.ref == "main" and .base.repo.full_name == $repo and
      .head.repo.full_name == $repo and .head.sha == $sha)' >/dev/null || {
  echo 'Expected the current head of an open owner PR from this repository to main' >&2
  exit 1
}
git fetch --no-tags origin "$SWIFT_SHA"
git merge-base --is-ancestor HEAD "$SWIFT_SHA" || { echo 'Sync the PR with main first' >&2; exit 1; }
changes=$(git diff --raw --no-renames --no-abbrev HEAD "$SWIFT_SHA")
allowed=$'^:100644 100644 [0-9a-f]{40} [0-9a-f]{40} M\tios/Ripcord/[A-Za-z0-9_]+\\.swift$'
while IFS= read -r change; do
  [[ $change =~ $allowed ]] || {
    echo 'Only edits to existing Ripcord Swift files are allowed. Sync the PR with main.' >&2
    exit 1
  }
done <<<"$changes"
git restore --source="$SWIFT_SHA" --worktree -- ios/Ripcord
echo "Testing $SWIFT_SHA on $GITHUB_SHA"
git diff --stat
