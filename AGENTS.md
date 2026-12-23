Ripcord is a self-hosted, Discord-like app: a Rust server that supervises LiveKit, a GPUI desktop app, and a SwiftUI iOS app over a UniFFI Rust core. Read `docs/plan.md` for the scope and the definition of working, and `docs/stack-decision.md` for why each library was chosen. It replaced the Bun/Electron v2.8 app in the `jonocairns/ripcord` repo and keeps that app's SQLite schema.

## Where work runs

- Desktop work can run on Windows, macOS or Linux. Use the current runner by default and verify platform-specific behaviour on the affected OS.
- Run macOS desktop checks, iOS builds and simulator tests on `macbook-pro-4-amp-app`. For a new thread there, use `executor: runner`, `runner_id: macbook-pro-4-amp-app` and `working_directory: /Users/jono`. The repo is at `/Users/jono/ripcord-rs`.
- `main` is the integration branch. Build each chunk in its own worktree from the repo root: `git worktree add ../rc-<chunk> -b <chunk> main`. Remove the worktree after merging.
- Run Cargo from the repo root through Nix where available (`nix develop -c cargo test`), or use the native toolchain (`cargo test`).

## Disk and CPU

- **Give each worktree its own target directory.** Use Cargo's local `target/` or the scripts' default `$HOME/.cache/rc-target/<worktree-dir-name>`. Sharing a target directory across worktrees can silently build against another worktree's sources. Delete the chunk's target directory when removing its worktree. Standalone crates with their own names, such as the spikes under `spikes/`, may share `$HOME/.cache/rc-target/desktop`.

- Each coordinator runs at most two builder threads at a time. Before the first heavy build, check free space on the volume holding the target directory (`Get-PSDrive` on Windows or `df -h` on macOS and Linux). Stop and report if less than 15 GB is free.

## Engineering rules

- Before changing or reviewing desktop or iOS UI, read [the theme guide](docs/theme.md). It explains Ripcord’s visual style, which components to reuse and how to check the result.
- Commit with conventional prefixes (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`).
- Add an e2e scenario for new behaviour.
- `crates/protocol` is shared by the server, desktop and iOS. Make additive changes; tell the other lanes about any change that breaks them.
- Keep the SQLite schema compatible with v2.8's Drizzle schema, whose migrations are copied in `crates/server/drizzle`. New tables and columns are additive and nullable or defaulted.
- Prefer the simplest code that meets the plan. No speculative configurability, no abstractions with one user.
- Hard design or library decisions go to a Fable (`anthropic/claude-fable-5-2`) or Astra (`openai/gpt-6.2-astra`) thread, with web research when picking a library.

## Before calling a PR merge-ready

- Require passing automatic checks and the affected platform suites on the candidate revision. Report which suites passed and where. CI covers Linux (`scripts/check.sh` and `scripts/e2e.sh --docker` with `RIPCORD_SKIP_DESKTOP=1`) and Windows desktop tests for relevant changes. For local server checks, use `scripts/e2e.sh` without `--docker` unless the Dockerfile or server packaging changed.
- Run Apple checks during development on the Mac above. For desktop changes affecting macOS, run `scripts/check.sh` and `scripts/e2e.sh` with `RIPCORD_SKIP_DESKTOP` unset. For iOS or UniFFI changes, run `scripts/e2e-ios.sh` once with `RIPCORD_IOS_SHARD` unset so it covers the whole scheme.
- Apply those checks to each affected client when changing shared Rust, protocol or server behaviour. For example, a reconnect change in `crates/client` needs both Mac suites even if no UI files changed.
- Only run trusted code on the personal Mac. If the Mac is offline or the change is untrusted, report missing Apple checks as blockers. A [manual full regression](README.md#development) on the same revision can satisfy them. Automatic CI alone does not verify Apple clients.

## Reviews

Each chunk is reviewed by a different thread than the one that built it. **Reviews are proportional and do not chase edge cases.** Report only what a user or operator would plausibly hit: wrong behaviour against the plan or the old app's tests, auth and permission holes, data loss, crashes and panics on reachable input, leaks or unbounded growth in long-lived state, and missing e2e coverage of the chunk's main paths. Rank findings, give each a concrete fix, and keep must-fix items to about five; put the rest under optional. Do not ask for tests of trivial code, defensive handling of impossible states, or style changes that the formatter and clippy already cover.
