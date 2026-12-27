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
  docker rm -f "$name" "$name-previous" "$name-next" "$name-source" "$name-proxy" >/dev/null 2>&1 || true
  docker network rm "$name" >/dev/null 2>&1 || true
  docker image rm "$tag" "$name:old" "$name:bad" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
mkdir "$work/data" "$work/proxy"
echo keep >"$work/data/upload"
# Keep the production script's destinations fixed. Only the test copy uses a sandbox.
sed -e "s|^data=.*|data=$work/data|" -e "s|^name=.*|name=$name|" -e "s|^tag=.*|tag=$tag|" \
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
docker network create --subnet 192.0.2.0/24 --ip-range 192.0.2.128/25 "$name" >/dev/null
docker run -d --name "$name" --network "$name" -v "$work/data:/root/.config/sharkord" \
  -e RIPCORD_RTC_IP=$ip -e RIPCORD_RTC_PORT=41000 \
  -p $ip:41000:41000/tcp -p $ip:41000:41000/udp "$name:old" >/dev/null
# Exercise the real HTTPS check across a separate proxy, including DNS after rename.
export RIPCORD_PREVIEW_PROXY=$name-proxy CURL_CA_BUNDLE=$work/proxy/cert.pem
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost \
  -addext "subjectAltName=IP:$ip" -keyout "$work/proxy/key.pem" -out "$CURL_CA_BUNDLE" 2>/dev/null
cat >"$work/proxy/default.conf" <<EOF
server {
  listen 443 ssl;
  ssl_certificate /etc/nginx/conf.d/cert.pem;
  ssl_certificate_key /etc/nginx/conf.d/key.pem;
  resolver 127.0.0.11 valid=1s ipv6=off;
  location / {
    set \$backend $name;
    proxy_pass http://\$backend:4991;
    proxy_set_header X-Forwarded-For \$remote_addr;
  }
}
EOF
docker run -d --name "$name-proxy" --network "$name" --ip 192.0.2.2 -p "$ip::443" \
  -v "$work/proxy:/etc/nginx/conf.d:ro" \
  nginx:stable-alpine@sha256:83cc137be6094da4a311e2882a048eb15d463ff06250f4c05dd611d27468bdce >/dev/null
export RIPCORD_PREVIEW_URL="https://$(docker port "$name-proxy" 443/tcp)"
curl --noproxy '*' --retry 15 --retry-all-errors --retry-delay 1 -fsS "$RIPCORD_PREVIEW_URL/healthz"
docker tag "$base" "$tag"
if bash "$work/swap.sh" "$ip" wrong "$image"; then exit 1; fi
if RIPCORD_PREVIEW_PROXY=missing bash "$work/swap.sh" "$ip" "$revision" "$image"; then exit 1; fi
# The server itself has a dynamic address on the same bridge.
if RIPCORD_PREVIEW_PROXY=$name bash "$work/swap.sh" "$ip" "$revision" "$image"; then exit 1; fi
if CURL_CA_BUNDLE="$work/missing.pem" bash "$work/swap.sh" "$ip" "$revision" "$image"; then exit 1; fi
apns=$work/data-deploy/apns
mkdir -p "$apns"
if bash "$work/swap.sh" "$ip" "$revision" "$image"; then exit 1; fi
echo TESTTEAM01 >"$apns/team-id"
echo TESTKEY001 >"$apns/key-id"
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$apns/AuthKey_TESTKEY001.p8"
test ! -e "$work/data.backup.tgz"
test "$(docker inspect -f '{{.State.Running}}' "$name")" = true
bash "$work/swap.sh" "$ip" "$revision" "$image"
current=$(docker inspect -f '{{.Id}}' "$name")
test "$(docker inspect -f '{{.Image}}' "$name")" = "$image"
docker inspect "$current" | jq -e '.[0] |
  any(.Mounts[]; .Destination == "/run/secrets/ripcord-apns.p8" and .RW == false) and
  (.Config.Env | contains(["RIPCORD_APNS_TEAM_ID=TESTTEAM01", "RIPCORD_APNS_KEY_ID=TESTKEY001",
    "RIPCORD_APNS_KEY_PATH=/run/secrets/ripcord-apns.p8", "RIPCORD_APNS_TOPIC=io.github.jonocairns.ripcord.preview"]))' >/dev/null
proxy_ip=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$name-proxy")
docker inspect "$current" | jq -e --arg proxy "$proxy_ip" '
  .[0] | (.HostConfig.PortBindings["4991/tcp"] == null) and
  ($proxy | length > 0) and (.Config.Env | index("RIPCORD_TRUSTED_PROXIES="+$proxy) != null)' >/dev/null
docker exec "$current" cat /proc/1/status | awk '
  /^CapBnd:/ { empty = $2 ~ /^0+$/ }
  /^NoNewPrivs:/ { restricted = $2 == 1 }
  END { exit !(empty && restricted) }'
test "$(tar -xOf "$work/data.backup.tgz" ./upload)" = keep
bash "$work/swap.sh" "$ip" "$revision" "$image"
test "$(docker inspect -f '{{.Id}}' "$name")" = "$current"
test ! -e "$work/data.backup.previous.tgz"
echo updated >"$work/data/upload"
touch "$apns/disabled"
docker tag "$name:bad" "$tag"
if bash "$work/swap.sh" "$ip" bad "$(docker image inspect -f '{{.Id}}' "$tag")"; then exit 1; fi
test "$(docker inspect -f '{{.Id}}' "$name")" = "$current"
docker exec "$current" cat /run/secrets/ripcord-apns.p8 | cmp - "$apns/AuthKey_TESTKEY001.p8"
test "$(docker image inspect -f '{{.Id}}' "$tag")" = "$image"
test "$(tar -xOf "$work/data.backup.previous.tgz" ./upload)" = keep
test "$(tar -xOf "$work/data.backup.tgz" ./upload)" = updated
test "$(cat "$work/data/upload")" = updated
bash "$work/swap.sh" "$ip" "$revision" "$image"
docker inspect "$name" | jq -e '.[0] | (.HostConfig.Binds | length) == 1 and
  all(.Config.Env[]; startswith("RIPCORD_APNS_") | not)' >/dev/null
curl --noproxy '*' -fsS "$RIPCORD_PREVIEW_URL/healthz" | jq -e '.checks.db == true'
echo 'Preview upgrade, repeat and failed update rollback passed'
