#!/usr/bin/env bash
# Builds the Linux desktop app in Docker and writes
# ripcord-desktop-<version>-linux-<arch>.tar.gz to $CARGO_TARGET_DIR/linux/.
# The architecture is Docker's own unless RIPCORD_DOCKER_PLATFORM names
# another, such as linux/amd64, which builds under emulation and is slow.
#
# It uses a buildx builder of its own, rc-desktop-linux, whose cargo caches
# make rebuilds fast. Remove it to free the space (about 6 GB):
#   docker buildx rm rc-desktop-linux
set -euo pipefail

rust_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$(dirname "$rust_dir")")}"
builder=rc-desktop-linux
docker buildx inspect "$builder" >/dev/null 2>&1 ||
  docker buildx create --name "$builder" --driver docker-container >/dev/null
platform=()
[ -n "${RIPCORD_DOCKER_PLATFORM:-}" ] && platform=(--platform "$RIPCORD_DOCKER_PLATFORM")
docker buildx build --builder "$builder" ${platform[@]+"${platform[@]}"} \
  -f "$rust_dir/crates/desktop/packaging/linux/Dockerfile" \
  --build-context icons="$rust_dir/../apps/desktop/assets/icons" \
  --target out --output "type=local,dest=$target_dir/linux" "$rust_dir"
ls "$target_dir"/linux/*.tar.gz
