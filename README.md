# Ripcord

A self-hosted, Discord-like chat app with voice, video and screen share, built for a small memory footprint.

- **Server:** Rust (axum and SQLite) in one Docker container, with LiveKit as the media server. It opens a Ripcord v2.8 database as it is.
- **Desktop:** a native GPUI app. macOS and [Windows](docs/windows-capture.md) support webcam and screen sharing with audio. Windows still needs hardware testing. Linux can watch but cannot capture yet.
- **iOS:** a SwiftUI app over a shared Rust core.

To run a server, see [docs/self-hosting.md](docs/self-hosting.md). For the design and its reasons, see [docs/plan.md](docs/plan.md) and [docs/stack-decision.md](docs/stack-decision.md).

## Development

Everything runs through the Nix shell, which provides rustup; `rust-toolchain.toml` pins Rust.

```sh
scripts/check.sh        # fmt, clippy -D warnings, unit tests
scripts/e2e.sh          # real server, real LiveKit, desktop flows
scripts/e2e.sh --ios    # also the iOS UI tests on a simulator (needs Xcode and xcodegen)
scripts/e2e.sh --docker # also the suite against the Docker image
scripts/desktop-app.sh  # build and open the macOS app; --dmg for a disk image
```

CI (`.github/workflows/ci.yml`) runs on every pull request and push to `main`: check.sh and the native and Docker end-to-end suites on Linux without the desktop crate, desktop unit and synthetic LiveKit media tests on Windows, and the full gate on macOS with the desktop app and the iOS UI tests.

## Preview

Each owner push to `main` starts the [private Preview deployment](docs/preview.md). Once CI passes for that commit, GitHub Actions builds all three clients and the server, sends iOS to internal TestFlight and delivers the desktop packages and image to Tycho over Tailscale. Preview stays LAN-only. Pull requests and manual CI runs never deploy.
