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

Pull requests and pushes to `main` run Linux formatting, clippy, unit tests and native and Docker end-to-end tests without the desktop crate. Windows runs desktop unit and LiveKit media tests for desktop, shared and unrecognised changes. Documentation-only pull requests skip both jobs.

Run Apple tests on a Mac before merging changes that affect those clients, including changes to shared code. For macOS desktop, run `scripts/check.sh` and `scripts/e2e.sh`. For iOS, run `scripts/e2e-ios.sh` for unit and UI tests in one simulator session.

For a **full regression** on GitHub, choose **Actions → CI → Run workflow**, select the branch and leave **Run Windows only** unchecked, or run `gh workflow run ci.yml --ref BRANCH`. This adds macOS desktop checks and two iOS simulator jobs (voice and everything else) to Linux and Windows. Manual runs never deploy.

## Preview

Each owner push to `main` starts the [private Preview deployment](docs/preview.md). GitHub Actions compiles the desktop clients, iOS Rust framework and server alongside CI. Only after the required automatic checks pass can it run release checks, configure and sign packages, send iOS to internal TestFlight and deliver the desktop packages and image to Tycho over Tailscale. Preview stays LAN-only. Pull requests and manual CI runs never deploy.
