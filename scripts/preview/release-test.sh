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
    *git/ref/heads/main*) echo "${tip:-$GITHUB_SHA}" ;;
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
    */git/ref/tags/v0.2.0) jq -nc --arg sha "${target:-$GITHUB_SHA}" '{object:{type:"commit",sha:$sha}}' ;;
    'https://api.appstoreconnect.apple.com/v1/builds?filter[app]=6845740878&filter[preReleaseVersion.platform]=IOS&filter[preReleaseVersion.version]=0.7.0&filter[version]=57')
      jq -nc --arg audience "${audience:-APP_STORE_ELIGIBLE}" --argjson expired "${expired:-false}" \
        '{data:[{id:"test",attributes:{processingState:"VALID",buildAudienceType:$audience,expired:$expired}}]}' ;;
    *) return 22 ;;
  esac
}
export -f curl
test "$(bash scripts/preview/release-sha.sh)" = "$GITHUB_SHA"
if current=0.3.0 bash scripts/preview/release-sha.sh; then exit 1; fi
GITHUB_EVENT_NAME=push bash scripts/preview/ios-authorized.sh
if GITHUB_EVENT_NAME=push target=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bash scripts/preview/ios-authorized.sh; then exit 1; fi

# Release checks must read the exact Ripcord build without distributing it.
xcrun() { echo eyJtest; }
export -f xcrun
(
  export RUNNER_TEMP=$work ASC_KEY_ID=test ASC_ISSUER_ID=test ASC_PRIVATE_KEY=test
  export APP_VERSION=0.7.0 GITHUB_RUN_NUMBER=57
  bash scripts/preview/testflight.sh
  if audience=INTERNAL_ONLY bash scripts/preview/testflight.sh; then exit 1; fi
  if expired=true bash scripts/preview/testflight.sh; then exit 1; fi
)

# Exercise the manual path with real Git trees but no network or signing credentials.
(
  export GITHUB_EVENT_NAME=workflow_dispatch GITHUB_REF=refs/heads/main
  export GITHUB_ACTOR=jonocairns GITHUB_TRIGGERING_ACTOR=jonocairns
  mkdir -p "$work/trial/scripts/preview" "$work/trial/ios/Ripcord"
  cp scripts/preview/ios-{authorized,source}.sh "$work/trial/scripts/preview/"
  cd "$work/trial"
  git init -q -b main
  git config user.email test@example.org
  git config user.name Test
  echo original >ios/Ripcord/Voice.swift
  git add . && git commit -qm base
  base=$(git rev-parse HEAD)
  echo trial >ios/Ripcord/Voice.swift
  git commit -qam trial
  reviewed=$(git rev-parse HEAD)
  echo changed >>scripts/preview/ios-authorized.sh
  git commit -qam mixed
  mixed=$(git rev-parse HEAD)
  git switch -q --detach "$reviewed"
  rm ios/Ripcord/Voice.swift
  ln -s ../../scripts/preview/ios-authorized.sh ios/Ripcord/Voice.swift
  git commit -qam symlink
  link=$(git rev-parse HEAD)
  git switch -q --detach "$base"
  git remote add origin "$PWD"
  trial() {
    local fixture
    fixture=$(jq -nc --arg repo "$GITHUB_REPOSITORY" --arg head "${source:-$GITHUB_REPOSITORY}" \
      --arg sha "${head_sha:-${SWIFT_SHA:-}}" '[{state:"open",user:{login:"jonocairns"},base:{ref:"main",repo:{full_name:$repo}},head:{repo:{full_name:$head},sha:$sha}}]')
    GITHUB_SHA=$base pr=$fixture bash scripts/preview/ios-source.sh
  }
  reject() {
    if trial >"$work/output" 2>&1; then echo 'Unexpected TestFlight approval' >&2; exit 1; fi
    git diff --exit-code
  }
  trial
  GITHUB_REF=refs/heads/other reject
  GITHUB_TRIGGERING_ACTOR=other reject
  tip=stale reject
  SWIFT_SHA=main reject
  SWIFT_SHA=$reviewed source=fork reject
  SWIFT_SHA=$reviewed head_sha=$mixed reject
  SWIFT_SHA=$mixed reject
  SWIFT_SHA=$link reject
  SWIFT_SHA=$reviewed trial
  test "$(cat ios/Ripcord/Voice.swift)" = trial
  git diff --exit-code "$reviewed"
)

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
