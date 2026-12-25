#!/usr/bin/env bash
# The Docker smoke test, kept out of e2e.sh's default run (`e2e.sh --docker`
# runs it after the native suite). Builds the image for this machine's
# architecture, then starts it three times, each on its own named volume: a
# fresh one, a copy of the v2.8 fixture database, and a fresh one with a 3 s
# WebSocket idle timeout. It checks that the container listens only on HTTP
# and the two media ports, then runs the e2e suite against the containers,
# with real media through the published ports. It skips the scenarios that
# start a native server of their own or read LiveKit's loopback pprof port,
# which the container does not publish; e2e.sh covers those.
#
# RIPCORD_DOCKER_IMAGE names the image (default ripcord-server:dev), which is
# removed on exit unless RIPCORD_DOCKER_KEEP=1. RIPCORD_DOCKER_PLATFORM
# builds and runs another platform, such as linux/amd64, under emulation.
# RIPCORD_DOCKER_BUILDER picks a buildx builder. A heavy run: take the
# shared heavy-run lock on shared machines.
#
# The build leaves layers and the cargo registry and target caches (about
# 3 GB) in the builder. To remove them without touching anyone else's build
# cache, use a builder of your own and remove it afterwards:
#   docker buildx create --name rc-e2e --driver docker-container
#   RIPCORD_DOCKER_BUILDER=rc-e2e scripts/docker-e2e.sh
#   docker buildx rm rc-e2e && docker image rm moby/buildkit:buildx-stable-1
# (the last only if nothing else uses that BuildKit image).
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${IN_NIX_SHELL:-}" ] && command -v nix >/dev/null; then
  exec nix develop "$rust_dir" -c "$0" "$@"
fi

cd "$rust_dir"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$rust_dir")}"
cargo build --locked --features ripcord-client/test-loopback --bin ripcord-server --bin ripcord-e2e --bin ripcord-voice-peer
bin="$CARGO_TARGET_DIR/debug"

image="${RIPCORD_DOCKER_IMAGE:-ripcord-server:dev}"
case "$(uname -m)" in arm64 | aarch64) arch=arm64 ;; *) arch=amd64 ;; esac
platform="${RIPCORD_DOCKER_PLATFORM:-linux/$arch}"
fixture="$rust_dir/crates/e2e/fixtures/v2.8"
work="$(mktemp -d)"
containers=()
volumes=()

cleanup() {
  local status=$?
  for c in "${containers[@]}"; do
    docker logs "$c" >"$work/$c.log" 2>&1 || status=1
  done
  if ! python3 scripts/check-diagnostics.py "$work" "$status"; then
    status=1
  elif [ "$status" -ne 0 ]; then
    for log in "$work"/*.log; do
      [ -f "$log" ] && { echo "--- last lines of $(basename "$log")"; tail -n 20 "$log"; }
    done
  fi
  [ ${#containers[@]} -gt 0 ] && docker rm -f "${containers[@]}" >/dev/null 2>&1
  [ ${#volumes[@]} -gt 0 ] && docker volume rm "${volumes[@]}" >/dev/null 2>&1
  [ "${RIPCORD_DOCKER_KEEP:-}" = 1 ] || docker image rm "$image" >/dev/null 2>&1
  rm -rf "$work"
  exit "$status"
}
trap cleanup EXIT

docker buildx build ${RIPCORD_DOCKER_BUILDER:+--builder "$RIPCORD_DOCKER_BUILDER"} \
  --platform "$platform" -t "$image" --load -f "$rust_dir/Dockerfile" "$rust_dir"
docker image inspect -f '{{.Size}}' "$image" |
  awk -v image="$image" '{ printf "image %s: %.1f MB\n", image, $1 / 1e6 }'

# A port free for both TCP and UDP on 127.0.0.1.
free_port() {
  python3 -c '
import socket
while True:
    t = socket.socket()
    t.bind(("127.0.0.1", 0))
    port = t.getsockname()[1]
    u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        u.bind(("127.0.0.1", port))
        print(port)
        break
    except OSError:
        pass
'
}

# Starts container $1 on a new volume with the extra `docker run` arguments
# after it, and sets $url, $container and $rtc. A container named fixture
# gets the v2.8 fixture database first. Media is published and announced on
# 127.0.0.1, with the same port inside and out, since LiveKit announces its
# own port number.
start_container() {
  local name=$1 http
  shift
  container="rc-e2e-$name-$$"
  http=$(free_port)
  rtc=$(free_port)
  volumes+=("$container")
  docker volume create "$container" >/dev/null
  containers+=("$container")
  docker create --name "$container" -v "$container:/root/.config/sharkord" \
    -p "127.0.0.1:$http:4991" -p "127.0.0.1:$rtc:$rtc/tcp" -p "127.0.0.1:$rtc:$rtc/udp" \
    -e RIPCORD_RTC_PORT="$rtc" -e RIPCORD_RTC_IP=127.0.0.1 \
    -e RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE=1000 "$@" "$image" >/dev/null
  if [ "$name" = fixture ]; then
    docker cp -q "$fixture/db.sqlite" "$container:/root/.config/sharkord/db.sqlite"
  fi
  docker start "$container" >/dev/null
  url="http://127.0.0.1:$http"
  for _ in $(seq 300); do
    curl -sf "$url/healthz" >/dev/null && return
    [ "$(docker inspect -f '{{.State.Running}}' "$container")" = true ] ||
      { echo "the $name container exited during start" >&2; return 1; }
    sleep 0.1
  done
  echo "the $name container did not answer on $url" >&2
  return 1
}

# The container's listening TCP and bound UDP sockets that are not on
# loopback, as proto/port.
exposed() {
  {
    docker exec "$1" cat /proc/net/tcp /proc/net/tcp6 | awk '$4 == "0A" { print "tcp", $2 }'
    docker exec "$1" cat /proc/net/udp /proc/net/udp6 | awk '$2 ~ /^[0-9A-F]+:[0-9A-F]+$/ { print "udp", $2 }'
  } | while read -r proto addr; do
    case "${addr%:*}" in
      0100007F | 00000000000000000000000001000000 | 0000000000000000FFFF00000100007F) continue ;;
    esac
    echo "$proto/$((16#${addr#*:}))"
  done | sort -u | tr '\n' ' '
}

start_container fresh
fresh_url=$url
fresh=$container
fresh_rtc=$rtc

start_container fixture
fixture_url=$url
fixture_container=$container

idle_timeout_secs=3
start_container idle -e RIPCORD_IDLE_TIMEOUT_SECS="$idle_timeout_secs"
idle_url=$url

# Only HTTP and the two media ports, once livekit-server is up.
want=$(printf '%s\n' tcp/4991 "tcp/$fresh_rtc" "udp/$fresh_rtc" | sort | tr '\n' ' ')
for _ in $(seq 100); do
  got=$(exposed "$fresh")
  [ "$got" = "$want" ] && break
  sleep 0.2
done
echo "listening outside loopback: $got"
[ "$got" = "$want" ] || { echo "expected only: $want" >&2; exit 1; }

# The image ships the pinned livekit-server, so no container may fetch one.
for c in "${containers[@]}"; do
  if docker logs "$c" 2>&1 | grep -q "downloading livekit-server"; then
    echo "$c downloaded livekit-server instead of using the image's copy" >&2
    exit 1
  fi
done

RIPCORD_E2E_SKIP="after a drop and a restart|livekit-server restarts|admin failures|heap flat|trusted proxies|link previews|voice alerts" \
  RIPCORD_E2E_URL="$fresh_url" \
  RIPCORD_E2E_CONTAINER_FRESH="$fresh" \
  RIPCORD_E2E_CONTAINER_FIXTURE="$fixture_container" \
  RIPCORD_E2E_CONTAINER_IDLE="$container" \
  RIPCORD_E2E_FIXTURE_URL="$fixture_url" \
  RIPCORD_E2E_FIXTURE="$fixture/fixture.json" \
  RIPCORD_E2E_IDLE_URL="$idle_url" \
  RIPCORD_E2E_IDLE_TIMEOUT_SECS="$idle_timeout_secs" \
  RIPCORD_E2E_SERVER_BIN="$bin/ripcord-server" \
  RIPCORD_E2E_WORK="$work" \
  RIPCORD_E2E_VOICE_PEER_BIN="$bin/ripcord-voice-peer" \
  RIPCORD_E2E_LIVEKIT_DEBUG_URL="http://127.0.0.1:9" \
  "$bin/ripcord-e2e" 2>"$work/client-json.log"
