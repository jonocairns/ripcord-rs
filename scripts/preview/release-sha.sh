#!/usr/bin/env bash
# Resolve the current release independently on GitHub's runners and on Tycho.
# Ordinary feature pushes leave version.txt unchanged. A new release supersedes retries.
set -euo pipefail
api() {
  curl -fsS --max-time 30 ${GH_TOKEN:+-H "Authorization: Bearer $GH_TOKEN"} \
    "https://api.github.com/repos/jonocairns/ripcord-rs/$1"
}
version=$(api 'contents/version.txt?ref=main' | jq -er '.content | rtrimstr("\n") | @base64d')
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
api "releases/tags/v$version" | jq -e --arg tag "v$version" \
  '.tag_name == $tag and .draft == false and .prerelease == false' >/dev/null
api "git/ref/tags/v$version" | jq -er '.object | select(.type == "commit") | .sha | select(test("^[a-f0-9]{40}$"))'
