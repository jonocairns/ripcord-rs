#!/usr/bin/env bash
# Exercise the actual signing CLI and publication order without GitHub writes.
set -euo pipefail
root=$PWD
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir -p crates/desktop dist scripts/preview
echo 'echo "$current"' > scripts/preview/release-sha.sh
echo 1.2.30 > version.txt
file=Ripcord-1.2.30-windows-x64-setup.exe
echo 'fixture' > "dist/$file"
export DESKTOP_UPDATE_SIGNING_KEY UPDATE_NOTES
DESKTOP_UPDATE_SIGNING_KEY=$(openssl genpkey -algorithm Ed25519)
UPDATE_NOTES=$'Updates for tēnei\nLine 2'
sign() { node "$root/scripts/windows/sign-update.mjs" dist; }
openssl pkey -pubout <<<"$DESKTOP_UPDATE_SIGNING_KEY" > pub.pem
printf '%064d\n' 1 > crates/desktop/update-keys.txt
if sign 2>error; then exit 1; fi
grep -q 'must pin' error
openssl pkey -pubin -in pub.pem -outform der | tail -c 32 | xxd -p -c 32 >> crates/desktop/update-keys.txt
sign
manifest=dist/windows-x64.json
jq -e --arg notes "$UPDATE_NOTES" --arg file "$file" \
  '.version == "1.2.30" and .file == $file and .notes == $notes' "$manifest" >/dev/null
digest=$(sha512sum "dist/$file" | cut -d' ' -f1)
test "$(jq -r .sha512 "$manifest")" = "$digest"
jq -r .signature "$manifest" | xxd -r -p > signature
printf 'ripcord-rs-windows-x64-v1\nversion=1.2.30\nfile=%s\nsha512=%s\nnotes-sha256=%s' \
  "$file" "$digest" "$(printf %s "$UPDATE_NOTES" | sha256sum | cut -d' ' -f1)" > payload
openssl pkeyutl -verify -pubin -inkey pub.pem -rawin -in payload -sigfile signature

stable=Ripcord-windows-x64-setup.exe
export SHA=abc current=abc file stable
gh() {
  case "$*" in
    'release view windows-stable '*) echo '{"isDraft":false,"isPrerelease":true}' ;;
    'release view v1.2.30 '*) if [[ -f remote ]]; then echo "$file"; fi ;;
    "release upload v1.2.30 dist/$file") test ! -f remote; cp "dist/$file" remote ;;
    "release download v1.2.30 --pattern $file --output -") cat remote ;;
    "release upload windows-stable dist/$stable dist/$stable.sha256 --clobber")
      cp "dist/$stable" "dist/$stable.sha256" .
      if [[ -n ${corrupt:-} ]]; then echo 'changed' > "$corrupt"; fi ;;
    'release download windows-stable --pattern '*) cat "$5" ;;
    'release upload windows-stable dist/windows-x64.json --clobber') cp dist/windows-x64.json feed ;;
    *) return 1 ;;
  esac
}
export -f gh
publish() { bash "$root/scripts/windows/publish.sh"; }
if current=newer publish; then exit 1; fi
test ! -e remote
test ! -e "$stable"
test ! -e feed
for asset in "$stable" "$stable.sha256"; do
  if corrupt=$asset publish >/dev/null; then exit 1; fi
  test ! -e feed
done
publish
cmp remote "dist/$file"
cmp remote "$stable"
sha256sum -c "$stable.sha256"
cmp feed "$manifest"
rm feed
publish
cmp feed "$manifest"
rm feed "$stable" "$stable.sha256"
echo 'changed' > remote
if publish >/dev/null; then exit 1; fi
test ! -e "$stable"
test ! -e feed
echo 'Windows signing and publication checks passed'
