#!/usr/bin/env bash
# Run locally on Unraid. Only the pinned scripts under /boot run as root.
set -euo pipefail
umask 077
config=/boot/config/ripcord-preview
state=/mnt/cache/appdata/ripcord-preview-deploy
repo=jonocairns/ripcord-rs
ip=$(cat "$config/ip")
test -d "$state" || exit 0 # array offline
exec 8>/var/lock/ripcord-preview-pull.lock
flock -n 8 || exit 0

api() {
  curl -fsS --max-time 30 "https://api.github.com/repos/$repo/$1"
}
head_sha() {
  api git/ref/heads/preview | jq -er '.object.sha | select(test("^[a-f0-9]{40}$"))'
}

sha=$(head_sha)
for marker in "$state/latest/revision" "$state/attempt"; do
  if [[ -f $marker && $(cat "$marker") == "$sha" ]]; then exit 0; fi
done
run=$(api "actions/workflows/preview.yml/runs?event=push&branch=preview&head_sha=$sha&per_page=1" |
  jq -r --arg sha "$sha" --arg repo "$repo" '.workflow_runs[0] | select(
    .conclusion == "success" and .head_sha == $sha and .head_repository.full_name == $repo and
    .actor.login == "jonocairns" and .triggering_actor.login == "jonocairns") | .id')
[[ $run =~ ^[0-9]+$ ]] || exit 0
artifacts=$(api "actions/runs/$run/artifacts")
work=$(mktemp -d "$state/staging.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir packages

# The rolling prerelease is only a transport. Match every byte to the current
# push's immutable Actions artifact before decrypting anything or using Docker.
server=ripcord-preview-amd64.tar.gz
for file in windows-x64.zip.cms macos-arm64.dmg.cms "$server"; do
  digest=$(jq -er --arg file "$file" '.artifacts[] | select(.name == $file and .expired == false) | .digest' <<<"$artifacts")
  [[ $digest =~ ^sha256:[0-9a-f]{64}$ ]]
  curl --proto '=https' --retry 2 --max-time 600 -fsSL -o "$file" "https://github.com/$repo/releases/download/preview-packages/$file"
  echo "${digest#sha256:}  $file" | sha256sum -c -
done
for file in windows-x64.zip macos-arm64.dmg; do
  openssl cms -decrypt -binary -inform DER -inkey "$config/recipient.key" -recip "$config/recipient.pem" \
    -in "$file.cms" -out "packages/Ripcord-Preview-$file"
done
zip=packages/Ripcord-Preview-windows-x64.zip
unzip -tq "$zip"
test "$(unzip -p "$zip" 'Ripcord Preview/server.txt')" = "http://$ip:4992"

tag=ghcr.io/jonocairns/ripcord-rs:preview
config_blob=$(tar -xzOf "$server" manifest.json | jq -er --arg tag "$tag" '
  select(length == 1 and .[0].RepoTags == [$tag]) | .[0].Config')
[[ $config_blob =~ ^blobs/sha256/([a-f0-9]{64})$ ]]
image=${BASH_REMATCH[1]}
tar -xzOf "$server" index.json | jq -e --arg tag "$tag" '
  [.manifests[].annotations["io.containerd.image.name"]] == [$tag]' >/dev/null
tar -xzOf "$server" "$config_blob" >image.json
echo "$image  image.json" | sha256sum -c -
jq -e --arg sha "$sha" '.architecture == "amd64" and .os == "linux" and
  .config.Labels["org.opencontainers.image.revision"] == $sha' image.json >/dev/null
test "$(head_sha)" = "$sha" || exit 0
docker load -i "$server"
echo "$sha" >"$state/attempt"
bash "$config/tycho.sh" "$ip" "$sha" "sha256:$image"
echo "$sha" >packages/revision
rm -rf "$state/previous"
if [[ -d $state/latest ]]; then mv "$state/latest" "$state/previous"; fi
mv packages "$state/latest"
rm "$state/attempt"
