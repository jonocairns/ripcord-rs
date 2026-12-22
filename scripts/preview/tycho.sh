#!/usr/bin/env bash
# Installed on Tycho alongside receive.sh. Never execute a script from the download.
set -euo pipefail
umask 077
ip=$1 revision=$2 image=$3
name=ripcord-preview
tag=ghcr.io/jonocairns/ripcord-rs:preview
data=/mnt/cache/appdata/ripcord-preview
mount=/root/.config/sharkord
exec 9>/var/lock/ripcord-preview.lock
flock -n 9

healthy() {
  # The proxy has its own LAN address. Use the same private DNS as clients.
  curl --noproxy '*' --proto '=https' \
    -fs --max-time 3 --location --max-redirs 0 "$RIPCORD_PREVIEW_URL/healthz" |
    jq -e '.status == "ok" and .checks.db == true' >/dev/null
}

verify() {
  docker inspect --type container "$name" | jq -e --arg image "$image" --arg rev "$revision" '
    .[0] | .State.Running and .Image == $image and .Config.Labels["org.opencontainers.image.revision"] == $rev' >/dev/null || return 1
  healthy
}

# Refuse drift rather than replacing a different installation or a missing disk.
test -d "$data"
old=$(docker inspect --type container "$name" | jq -er --arg ip "$ip" --arg bind "$data:$mount" --arg network "$name" '
  .[0] | select(.State.Running and .HostConfig.NetworkMode == $network and
    (.NetworkSettings.Networks | keys) == [$network] and
    .HostConfig.Binds == [$bind] and .HostConfig.PortBindings == {
      "41000/tcp":[{HostIp:$ip,HostPort:"41000"}],
      "41000/udp":[{HostIp:$ip,HostPort:"41000"}]} and
    (.Config.Env | index("RIPCORD_RTC_IP="+$ip) != null and index("RIPCORD_RTC_PORT=41000") != null)) | .Id')
docker image inspect "$tag" | jq -e --arg image "$image" --arg rev "$revision" '
  .[0] | .Id == $image and .Architecture == "amd64" and .Os == "linux" and
    .Config.Labels["org.opencontainers.image.revision"] == $rev' >/dev/null
# A dynamic address can move on restart and put every login in one bucket.
docker network inspect "$name" | jq -e '
  .[0] | .Driver == "bridge" and any(.IPAM.Config[]; .IPRange | length > 0)' >/dev/null
proxy_ip=$(docker inspect --type container "${RIPCORD_PREVIEW_PROXY:?}" | jq -er --arg network "$name" '
  .[0] | select(.State.Running) | .NetworkSettings.Networks[$network] |
  select(.IPAddress == .IPAMConfig.IPv4Address) | .IPAddress | select(length > 0)') || {
  echo 'Preview needs a running proxy with a static address on its bridge' >&2
  exit 1
}
proxy="RIPCORD_TRUSTED_PROXIES=$proxy_ip"
if docker inspect "$old" | jq -e --arg image "$image" --arg proxy "$proxy" '
  .[0] | .Image == $image and (.Config.Env | index($proxy) != null)' >/dev/null; then
  verify
  echo "Preview $revision already healthy"
  exit 0
fi

healthy || { echo 'Preview HTTPS health check failed before swap' >&2; exit 1; }
old_image=$(docker inspect -f '{{.Image}}' "$old")
candidate=$(docker create --pull=never --name "$name-next" --network "$name" --restart unless-stopped \
  --security-opt no-new-privileges --cap-drop ALL \
  -v "$data:$mount" -e "RIPCORD_RTC_IP=$ip" -e RIPCORD_RTC_PORT=41000 -e "$proxy" \
  -p "$ip:41000:41000/tcp" -p "$ip:41000:41000/udp" "$image")

rollback() {
  trap - EXIT HUP INT TERM
  echo 'Preview update failed, restoring the previous container' >&2
  docker rm -f "$candidate"
  docker tag "$old_image" "$tag"
  if [[ $(docker inspect -f '{{.Name}}' "$old") != "/$name" ]]; then
    docker rename "$old" "$name"
  fi
  docker start "$old"
  for _ in {1..20}; do
    if healthy; then echo 'Previous Preview healthy again' >&2; exit 1; fi
    sleep 1
  done
  echo 'Check Preview manually before retrying' >&2
  exit 1
}
trap 'rollback' EXIT
trap 'exit 1' HUP INT TERM
if docker container inspect "$name-previous" >/dev/null 2>&1; then
  docker rm "$name-previous" # Only a stopped container, never its data.
fi
docker stop "$old"
# Snapshot SQLite (including WAL) and uploads while no process can write them.
tar -C "$data" -czf "$data.backup.new" .
if [[ -f $data.backup.tgz ]]; then
  mv "$data.backup.tgz" "$data.backup.previous.tgz"
fi
mv "$data.backup.new" "$data.backup.tgz"
docker rename "$old" "$name-previous"
docker rename "$candidate" "$name"
docker start "$candidate"
for _ in {1..30}; do
  if verify; then
    trap - EXIT HUP INT TERM
    echo "Preview $revision healthy"
    exit 0
  fi
  sleep 1
done
rollback
