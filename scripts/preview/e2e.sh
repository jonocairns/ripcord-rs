#!/usr/bin/env bash
# Exercise the real Docker swap on loopback with throwaway containers and data.
set -euo pipefail
base=${1:?pass the Preview image}
work=$(mktemp -d)
name=rc-preview-test-$$
tag=$name:preview
ip=127.0.0.1
revision=$(docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$base")
image=$(docker image inspect -f '{{.Id}}' "$base")
cleanup() {
  docker rm -f "$name" "$name-previous" "$name-next" "$name-source" >/dev/null 2>&1 || true
  docker image rm "$tag" "$name:old" "$name:bad" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
mkdir "$work/data"
echo keep >"$work/data/upload"
# Keep the production script's destinations fixed. Only the test copy uses a sandbox.
# This container test has no proxy or private DNS; check its loopback upstream.
sed -e "s|^data=.*|data=$work/data|" -e "s|^name=.*|name=$name|" -e "s|^tag=.*|tag=$tag|" \
    -e '/^  curl --noproxy/d' -e 's@^    -fs .*healthz"@  curl --noproxy "*" -fsS --max-time 3 http://127.0.0.1:4992/healthz@' \
    -e "s|^exec 9>.*|exec 9>$work/lock|" -e 's/{1\.\.30}/{1..4}/' \
    "$(dirname "$0")/tycho.sh" >"$work/swap.sh"
if ! command -v flock >/dev/null; then
  # macOS has no flock. This sandbox has exactly one caller.
  flock() { :; }
  export -f flock
fi
docker create --name "$name-source" "$base" >/dev/null
docker commit -c 'LABEL org.opencontainers.image.revision=old' "$name-source" "$name:old" >/dev/null
docker commit -c 'LABEL org.opencontainers.image.revision=bad' -c 'ENTRYPOINT ["/bin/sleep", "120"]' \
  "$name-source" "$name:bad" >/dev/null
docker run -d --name "$name" --network bridge -v "$work/data:/root/.config/sharkord" \
  -e RIPCORD_RTC_IP=$ip -e RIPCORD_RTC_PORT=41000 -p $ip:4992:4991 \
  -p $ip:41000:41000/tcp -p $ip:41000:41000/udp "$name:old" >/dev/null
curl --retry 15 --retry-all-errors --retry-delay 1 -fsS http://127.0.0.1:4992/healthz
docker tag "$base" "$tag"
if bash "$work/swap.sh" "$ip" wrong "$image"; then exit 1; fi
test "$(docker inspect -f '{{.State.Running}}' "$name")" = true
bash "$work/swap.sh" "$ip" "$revision" "$image"
current=$(docker inspect -f '{{.Id}}' "$name")
test "$(docker inspect -f '{{.Image}}' "$name")" = "$image"
docker inspect "$current" | jq -e '
  .[0] | .NetworkSettings.Networks.bridge.Gateway as $gateway |
  ($gateway | length > 0) and (.Config.Env | index("RIPCORD_TRUSTED_PROXIES="+$gateway) != null)' >/dev/null
docker exec "$current" cat /proc/1/status | awk '
  /^CapBnd:/ { empty = $2 ~ /^0+$/ }
  /^NoNewPrivs:/ { restricted = $2 == 1 }
  END { exit !(empty && restricted) }'
test "$(tar -xOf "$work/data.backup.tgz" ./upload)" = keep
bash "$work/swap.sh" "$ip" "$revision" "$image"
test "$(docker inspect -f '{{.Id}}' "$name")" = "$current"
test ! -e "$work/data.backup.previous.tgz"
echo updated >"$work/data/upload"
docker tag "$name:bad" "$tag"
if bash "$work/swap.sh" "$ip" bad "$(docker image inspect -f '{{.Id}}' "$tag")"; then exit 1; fi
test "$(docker inspect -f '{{.Id}}' "$name")" = "$current"
test "$(docker image inspect -f '{{.Id}}' "$tag")" = "$image"
test "$(tar -xOf "$work/data.backup.previous.tgz" ./upload)" = keep
test "$(tar -xOf "$work/data.backup.tgz" ./upload)" = updated
test "$(cat "$work/data/upload")" = updated
curl -fsS http://127.0.0.1:4992/healthz | jq -e '.checks.db == true'
echo 'Preview upgrade, repeat and failed update rollback passed'
