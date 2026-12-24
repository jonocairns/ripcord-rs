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
export GITHUB_OUTPUT=$work/output GITHUB_REPOSITORY=jonocairns/ripcord-rs RELEASE_BOT_USER_ID=42
export GITHUB_SHA=0123456789012345678901234567890123456789
export pr
pr=$(jq -nc --arg sha "$GITHUB_SHA" '[{merged_at:"today", merge_commit_sha:$sha,
  base:{ref:"main",repo:{id:1493314007}}, head:{ref:"release-please--branches--main",repo:{id:1493314007}},
  user:{type:"Bot",id:42}, labels:[{name:"autorelease: pending"}]}]')
gh() { echo "$pr"; }
export -f gh
context() {
  : > "$GITHUB_OUTPUT"
  pr=$(jq -c "$1" <<<"$pr") bash scripts/preview/release-context.sh
  test "$(cat "$GITHUB_OUTPUT")" = "release=$2"
}
context '.' pending
context '.[0].labels[0].name = "autorelease: tagged"' tagged
context '.[0].head.ref = "feature"' none
context '.[0].head.repo.id = 1' none
context '.[0].merge_commit_sha = "other"' none
context '.[0].merged_at = null' none
if RELEASE_BOT_USER_ID=43 bash scripts/preview/release-context.sh 2>"$work/error"; then exit 1; fi
grep -q 'Unexpected release PR author' "$work/error"

# A new feature at main must not displace a tag. A later release must.
curl() {
  case ${!#} in
    */contents/version.txt?ref=main) jq -nc --arg v "${current:-0.2.0}" '{content:($v|@base64)}' ;;
    */releases/tags/v0.2.0) echo '{"tag_name":"v0.2.0","draft":false,"prerelease":false}' ;;
    */git/ref/tags/v0.2.0) jq -nc --arg sha "$GITHUB_SHA" '{object:{type:"commit",sha:$sha}}' ;;
    *) return 22 ;;
  esac
}
export -f curl
test "$(bash scripts/preview/release-sha.sh)" = "$GITHUB_SHA"
if current=0.3.0 bash scripts/preview/release-sha.sh; then exit 1; fi
echo 'Release versions, approval and superseded release checks passed'
