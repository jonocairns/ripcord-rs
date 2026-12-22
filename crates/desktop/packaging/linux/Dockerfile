# Builds the desktop app for Linux and packs it as
# ripcord-desktop-<version>-linux-<arch>.tar.gz. Run it through
# scripts/desktop-linux.sh, which passes the assets excluded by .dockerignore:
#   docker buildx build -f crates/desktop/packaging/linux/Dockerfile \
#     --build-context assets=assets --target out \
#     --output type=local,dest=<dir> rust
# The archive extracts to bin/ and share/, so `tar -xzf … -C ~/.local
# --strip-components=1` installs it for one user.

ARG RUST_VERSION=1.100.1
ARG DEBIAN=trixie

FROM rust:${RUST_VERSION}-slim-${DEBIAN} AS build
ARG TARGETARCH
# webrtc-sys needs clang 21 or later for libwebrtc's hermetic libc++ (trixie
# ships 19, so it comes from apt.llvm.org) and glib headers; GPUI needs
# xkbcommon, Wayland, X11 and fontconfig; cpal needs ALSA.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl gpg \
 && curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key | gpg --dearmor -o /usr/share/keyrings/llvm.gpg \
 && echo "deb [signed-by=/usr/share/keyrings/llvm.gpg] http://apt.llvm.org/trixie/ llvm-toolchain-trixie-21 main" \
      > /etc/apt/sources.list.d/llvm.list \
 && apt-get update && apt-get install -y --no-install-recommends \
      clang-21 pkg-config libglib2.0-dev libasound2-dev libfontconfig-dev \
      libfreetype-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
      libx11-dev libx11-xcb-dev libxcb1-dev libvulkan-dev \
 && rm -rf /var/lib/apt/lists/*
ENV CC=clang-21 CXX=clang++-21
WORKDIR /src
COPY . .
COPY --from=assets . ./assets/
RUN --mount=type=cache,id=ripcord-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=ripcord-desktop-target-${TARGETARCH},target=/src/target \
    CARGO_PROFILE_RELEASE_STRIP=symbols \
    cargo build --release --locked -p ripcord-desktop --bin ripcord-desktop \
 && cp target/release/ripcord-desktop /ripcord-desktop

FROM debian:${DEBIAN}-slim AS package
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends imagemagick \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /ripcord-desktop /pkg/bin/ripcord-desktop
COPY crates/desktop/packaging/linux/com.ripcord.desktop.desktop /pkg/share/applications/
COPY --from=assets fonts/figtree/OFL.txt /pkg/share/licenses/ripcord-desktop/Figtree-LICENSE.txt
COPY --from=assets voice-filter/*.txt /pkg/share/licenses/ripcord-desktop/
COPY --from=assets icons/icon.png /tmp/icon.png
COPY crates/desktop/Cargo.toml /tmp/Cargo.toml
RUN set -eu; \
    for size in 128 256 512; do \
      mkdir -p /pkg/share/icons/hicolor/${size}x${size}/apps; \
      convert /tmp/icon.png -resize ${size}x${size} \
        /pkg/share/icons/hicolor/${size}x${size}/apps/com.ripcord.desktop.png; \
    done; \
    version=$(sed -n 's/^version = "\(.*\)"/\1/p' /tmp/Cargo.toml | head -n 1); \
    name=ripcord-desktop-$version-linux-$TARGETARCH; \
    mkdir /out; mv /pkg /out/$name; \
    tar -C /out -czf /out/$name.tar.gz $name; rm -rf /out/$name

FROM scratch AS out
COPY --from=package /out/ /
