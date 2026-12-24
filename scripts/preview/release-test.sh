#!/usr/bin/env bash
# Exercise the release gates without credentials, signing, or a live deployment.
set -euo pipefail

python3 - <<'PY'
import json, re, tomllib
from pathlib import Path

version = Path('version.txt').read_text().strip()
assert re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version)
manifest = json.loads(Path('.release-please-manifest.json').read_text())
assert manifest == {'.': version} or (not manifest and not Path('CHANGELOG.md').exists())
packages = tomllib.loads(Path('Cargo.lock').read_text())['package']
local = {p['name']: p['version'] for p in packages if 'source' not in p}
for member in tomllib.loads(Path('Cargo.toml').read_text())['workspace']['members']:
    package = tomllib.loads((Path(member) / 'Cargo.toml').read_text())['package']
    assert package['version'] == local[package['name']] == version, member
ios = Path('ios/preview.yml').read_text()
assert re.findall(r'MARKETING_VERSION: (\S+)', ios) == [version, version]
PY

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export GITHUB_REPOSITORY=jonocairns/ripcord-rs RELEASE_BOT_USER_ID=42
export GITHUB_SHA=0123456789012345678901234567890123456789
export pr
pr=$(jq -nc --arg sha "$GITHUB_SHA" '[{number:17, title:"release 9.9.9", merged_at:"today", merge_commit_sha:$sha,
  base:{ref:"main",repo:{id:1493314007}}, head:{ref:"release-please--branches--main",repo:{id:1493314007}},
  user:{type:"Bot",id:42}, labels:[{name:"autorelease: pending"}]}]')
gh() {
  case $* in
    *commits/*/pulls) echo "$pr" ;;
    *contents/version.txt*) printf '%s\n' "${current:-0.2.0}" | base64 ;;
    *git/matching-refs/tags/v0.2.0)
      if [[ -f published ]]; then
        jq -nc --arg sha "${target:-$GITHUB_SHA}" '[{ref:"refs/tags/v0.2.0",object:{sha:$sha}}]'
      else echo '[]'; fi ;;
    *'/releases -f '*) printf '%s\n' "$@" >>published ;;
    *'/issues/17/labels'*) echo "$*" >>labels ;;
    *) return 1 ;;
  esac
}
export -f gh
context() {
  local fixture
  fixture=$(jq -c "$1" <<<"$pr")
  test "$(pr=$fixture bash scripts/preview/release-context.sh)" = "$2"
}
context '.' 'pending 17'
context '.[0].labels[0].name = "autorelease: tagged"' 'tagged 17'
context '.[0].head.ref = "feature"' none
context '.[0].head.repo.id = 1' none
context '.[0].merge_commit_sha = "other"' none
context '.[0].merged_at = null' none
if RELEASE_BOT_USER_ID=43 bash scripts/preview/release-context.sh 2>"$work/error"; then exit 1; fi
grep -q 'Unexpected release PR author' "$work/error"

# A new feature at main must not displace a tag. A later release must.
curl() {
  case ${!#} in
    # GitHub terminates the encoded content as well as the version file with a newline.
    */contents/version.txt?ref=main) jq -nc --arg v "${current:-0.2.0}" '{content:((($v + "\n") | @base64) + "\n")}' ;;
    */releases/tags/v0.2.0) echo '{"tag_name":"v0.2.0","draft":false,"prerelease":false}' ;;
    */git/ref/tags/v0.2.0) jq -nc --arg sha "$GITHUB_SHA" '{object:{type:"commit",sha:$sha}}' ;;
    *) return 22 ;;
  esac
}
export -f curl
test "$(bash scripts/preview/release-sha.sh)" = "$GITHUB_SHA"
if current=0.3.0 bash scripts/preview/release-sha.sh; then exit 1; fi

# Exercise publication on a disposable checkout. Simulate a lost response
# after creating the release, before the PR's pending label was removed.
mkdir -p "$work/scripts/preview"
cp scripts/preview/{release-context,release-sha,publish}.sh "$work/scripts/preview/"
cd "$work"
echo 0.2.0 >version.txt
printf '# Changelog\n\n## [0.2.0](link)\n\nNew changes\n\n## 0.1.0 (date)\nOld changes\n' >CHANGELOG.md
if current=0.3.0 bash scripts/preview/publish.sh >/dev/null; then exit 1; fi
test ! -e published
bash scripts/preview/publish.sh
grep -qx "target_commitish=$GITHUB_SHA" published
grep -qx 'New changes' published
if grep -q 'Old changes' published; then exit 1; fi
rm labels
if target=wrong bash scripts/preview/publish.sh; then exit 1; fi
test ! -e labels
bash scripts/preview/publish.sh
test "$(grep -c '^tag_name=v0.2.0$' published)" = 1
grep -q 'autorelease: tagged' labels
grep -q 'DELETE .*pending' labels
echo 'Release versions, approval, publication and retry checks passed'
