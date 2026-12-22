#!/usr/bin/env bash
# inetd connects stdin and stdout to Tailscale Serve. Keep all logs on Tycho.
set -euo pipefail
umask 077
exec 3<&0 4>&1 </dev/null > >(logger -t ripcord-preview) 2>&1
trap 'echo "Preview deployment failed at line $LINENO"' ERR
# Only the loopback proxy supplies this header. Check its peer before calling GitHub.
read -r -t 5 -n 108 proxy proto peer _ <&3
[[ $proxy == PROXY && $proto == TCP4 && $peer =~ ^100\.[0-9.]+$ ]]
/usr/local/sbin/tailscale whois --json "$peer" | jq -e 'any(.Node.Tags[]?; . == "tag:ripcord-preview-ci")' >/dev/null

config=/boot/config/ripcord-preview
state=/mnt/cache/appdata/ripcord-preview-deploy
repo=jonocairns/ripcord-rs
ip=$(cat "$config/ip")
url=$(cat "$config/url")
proxy=$(cat "$config/proxy")
RIPCORD_PREVIEW_URL=$url bash "$config/check-url.sh"
test -d "$state"
exec 8>/var/lock/ripcord-preview-receive.lock
flock -n 8

api() {
  curl -fsS --max-time 30 "https://api.github.com/repos/$repo/$1"
}
head_sha() {
  api git/ref/heads/main | jq -er '.object.sha | select(test("^[a-f0-9]{40}$"))'
}

sha=$(head_sha)
run=$(api "actions/workflows/preview.yml/runs?event=push&branch=main&head_sha=$sha&per_page=1" |
  jq -er --arg sha "$sha" --arg repo "$repo" '.workflow_runs[0] | select(
    .status == "in_progress" and .head_sha == $sha and .head_repository.full_name == $repo and
    .repository.id == 1493314007 and .head_repository.id == .repository.id and
    .actor.id == 182836 and .triggering_actor.id == .actor.id and
    .actor.login == "jonocairns" and .triggering_actor.login == "jonocairns") | .id')
api "actions/runs/$run/jobs" | jq -e 'any(.jobs[]; .name == "deploy" and .status == "in_progress")' >/dev/null
artifacts=$(api "actions/runs/$run/artifacts")
work=$(mktemp -d "$state/staging.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir packages

# Only GitHub supplies lengths and digests. The peer sends no commands, paths or metadata.
server=ripcord-preview-amd64.tar.gz
for file in windows-x64.zip.cms macos-arm64.dmg.cms "$server"; do
  artifact=$(jq -ce --arg file "$file" '.artifacts[] | select(.name == $file and .expired == false)' <<<"$artifacts")
  digest=$(jq -er '.digest' <<<"$artifact")
  [[ $digest =~ ^sha256:[0-9a-f]{64}$ ]]
  timeout 300 head -c "$(jq -er '.size_in_bytes' <<<"$artifact")" <&3 >"$file"
  echo "${digest#sha256:}  $file" | sha256sum -c -
done
for file in windows-x64.zip macos-arm64.dmg; do
  openssl cms -decrypt -binary -inform DER -inkey "$config/recipient.key" -recip "$config/recipient.pem" \
    -in "$file.cms" -out "packages/Ripcord-Preview-$file"
done
zip=packages/Ripcord-Preview-windows-x64.zip
unzip -tq "$zip"
test "$(unzip -p "$zip" 'Ripcord Preview/server.txt')" = "$url"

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
test "$(head_sha)" = "$sha"
docker load -i "$server"
RIPCORD_PREVIEW_URL=$url RIPCORD_PREVIEW_PROXY=$proxy bash "$config/tycho.sh" "$ip" "$sha" "sha256:$image"
echo "$sha" >packages/revision
rm -rf "$state/previous"
if [[ -d $state/latest ]]; then mv "$state/latest" "$state/previous"; fi
mv packages "$state/latest"
echo "healthy $sha" >&4
