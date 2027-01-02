# Ripcord

A self-hosted, Discord-like chat app with voice, video and screen share, built for a small memory footprint.

- **Server:** Rust (axum and SQLite) in one Docker container, with LiveKit as the media server. It opens a Ripcord v2.8 database as it is.
- **Desktop:** a native GPUI app. macOS and [Windows](docs/windows-capture.md) support webcam and screen sharing with audio. Windows still needs hardware testing. Linux can watch but cannot capture yet.
- **iOS:** a SwiftUI app over a shared Rust core.
- **[Android](android/README.md):** a Kotlin and Jetpack Compose app over the same Rust core. It runs on ARM64 devices with Android 14 or later. Firebase Cloud Messaging is optional.

To run a server, see [docs/self-hosting.md](docs/self-hosting.md). Set up [alerts for unconfirmed voice cutoffs](docs/diagnostics.md#when-calls-fail). For the design and its reasons, see [docs/plan.md](docs/plan.md) and [docs/stack-decision.md](docs/stack-decision.md).

You can [report a security issue privately](https://github.com/jonocairns/ripcord-rs/security/advisories/new). Leave out private server addresses, credentials and message content.

See [Ripcord v2.9 feature parity](docs/feature-parity.md) for the ranked gaps and what to test before switching from Electron.

For Windows x64, [check and install the signed setup](docs/windows-updates.md#installing-and-upgrading) to get automatic updates. Ask your host privately for the server address. Preview stays private. Upgrade Preview, portable ZIPs, macOS and Linux manually.

## Development

For maintainer instructions, see [updating LiveKit](docs/livekit-maintenance.md), [testing and publishing Windows installers](docs/windows-release.md) and [publishing the website](docs/website.md).

The Nix shell provides rustup; `rust-toolchain.toml` pins Rust. For Android, [install the SDK and build the native library](android/README.md) before running Gradle.

```sh
scripts/check.sh        # text rules, fmt, clippy -D warnings, unit tests
scripts/e2e.sh          # real server, real LiveKit, desktop flows
scripts/e2e.sh --ios    # also the iOS UI tests on a simulator (needs Xcode and xcodegen)
scripts/e2e.sh --docker # also the suite against the Docker image
scripts/desktop-app.sh  # build and open the macOS app; --dmg for a disk image
```

**Run `scripts/suites.sh` on a branch to see which suites it needs before merge.** Pull requests use the same script to pick the automatic `linux`, `windows` and `website` checks. Cloudflare Pages builds previews when site inputs change. Run the Apple and Android suites the script prints on the development Mac. Release merges run Linux and Windows on the whole batch.

For a **full regression** on GitHub, choose **Actions → CI → Run workflow**, select the branch and leave **Run Windows only** unchecked, or run `gh workflow run ci.yml --ref BRANCH`. This adds macOS desktop checks and two iOS simulator jobs (voice and everything else) to Linux and Windows. Manual runs never deploy.

## Preview

Merge features into `main` as they pass review. Release Please collects them in one version and changelog PR. **Merge the release PR to publish a tag and start [Preview](docs/preview.md)**, including internal TestFlight and the private desktop packages and server on Tycho. You can keep merging features while it builds. Pull requests and manual CI runs never deploy.
