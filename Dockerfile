# syntax=docker/dockerfile:1
# The Ripcord server and its pinned livekit-server in one image. It keeps the
# v2.8 image's data volume (/root/.config/sharkord) and ports (4991 for HTTP,
# 40000 TCP and UDP for media), so upgrading swaps the image on the same
# volume. See docs/self-hosting.md.
#
# Build from the repo root for this machine's architecture:
#   docker buildx build -t ripcord-server --load -f rust/Dockerfile rust
# --platform linux/amd64 or linux/arm64 picks one; on another architecture
# the Rust build runs under emulation and takes much longer.

ARG RUST_VERSION=1.100.1
ARG DEBIAN=trixie

# livekit-server 1.14.0 from the release, checked against its checksums.txt
# and against the binary pins in crates/server/src/voice/livekit.rs, which
# the server checks again at start. A unit test there keeps the two in step.
FROM debian:${DEBIAN}-slim AS livekit
ARG TARGETARCH
ADD https://github.com/livekit/livekit/releases/download/v1.14.0/livekit_1.14.0_linux_${TARGETARCH}.tar.gz /tmp/livekit.tar.gz
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) archive=9e1e8fccab70d0b5c0c9a507e94d0935fa8aead7aeef9bb4140a1127a1af793b; \
             binary=5d8ed93ce31a93b8bb27c9f84a299844c59f85ec47bed3b685332943c6b6eed9 ;; \
      arm64) archive=30938fd4ffbee4d9e828e5c411342d7d3c9babe4dc0313b6046400ef7c4908c5; \
             binary=5b70ab01aeaf14692662a36339e1a5a570622e6be369a05ac894bc9563395035 ;; \
      *) echo "no pinned livekit-server for $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    echo "$archive  /tmp/livekit.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/livekit.tar.gz --no-same-owner -C / livekit-server; \
    echo "$binary  /livekit-server" | sha256sum -c -

FROM rust:${RUST_VERSION}-slim-${DEBIAN} AS server
ARG TARGETARCH
WORKDIR /src
COPY . .
RUN --mount=type=cache,id=ripcord-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=ripcord-target-${TARGETARCH},target=/src/target \
    CARGO_PROFILE_RELEASE_STRIP=symbols \
    cargo build --release --locked -p ripcord-server \
 && cp target/release/ripcord-server /ripcord-server

FROM debian:${DEBIAN}-slim
COPY --from=livekit /livekit-server /usr/local/bin/livekit-server
COPY --from=server /ripcord-server /usr/local/bin/ripcord-server
# The LiveKit admin client will not build without system CA certificates,
# though it only talks to livekit-server over loopback.
COPY --from=server /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
# The v2.8 image ran as root with its data in root's home; keeping both lets
# an existing volume work unchanged.
#
# Each password hash or check allocates argon2's 19 MiB on a blocking thread.
# glibc raises its mmap threshold after the first such free, so later ones
# come from that thread's arena and stay resident: eight logins at once held
# 138 MB. A fixed threshold returns every block over 128 KiB on free.
# livekit-server is a static Go binary and ignores it.
ENV RIPCORD_DATA_DIR=/root/.config/sharkord \
    RIPCORD_LIVEKIT_BIN=/usr/local/bin/livekit-server \
    GLIBC_TUNABLES=glibc.malloc.mmap_threshold=131072
EXPOSE 4991/tcp 40000/tcp 40000/udp
ENTRYPOINT ["/usr/local/bin/ripcord-server"]
