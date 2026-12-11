Ripcord is a self-hosted, Discord-like app: a Rust server that supervises LiveKit, a GPUI desktop app, and a SwiftUI iOS app over a UniFFI Rust core. Read `docs/plan.md` for the scope and the definition of working, and `docs/stack-decision.md` for why each library was chosen. It replaced the Bun/Electron v2.8 app in the `jonocairns/ripcord` repo and keeps that app's SQLite schema.

## Where work runs

- All agents and threads run on the runner `macbook-pro-4-amp-app`, never in cloud orbs or Mac satellites. Start new threads with `executor: runner`, `runner_id: macbook-pro-4-amp-app`, and `working_directory: /Users/jono`, then work in absolute paths. The runner refuses other directories.
- `main` is the integration branch, checked out at `/Users/jono/ripcord-rs`. Build each chunk in its own worktree: `git -C /Users/jono/ripcord-rs worktree add /Users/jono/rc-<chunk> -b <chunk> main`. Remove the worktree after merging.
- Run cargo through Nix from the repo root, for example `nix develop -c cargo test`.

## Disk and CPU

The Mac has 12 cores and 48 GB of RAM, and the disk is tight. **Give each worktree its own target directory**, `CARGO_TARGET_DIR=/Users/jono/.cache/rc-target/<worktree-dir-name>`, which the scripts use by default. Worktrees of the same workspace get the same artifact names, and Cargo judges freshness by file times, so a shared directory silently builds one worktree against another's sources. Delete a chunk's target directory when its worktree is removed. Standalone crates with their own names, such as the spikes under `spikes/`, may share `CARGO_TARGET_DIR=/Users/jono/.cache/rc-target/desktop`.

Each coordinator runs at most two builder threads at a time. Check `df -h /Users/jono` before a first heavy build and stop to report when under 15 GB is free.

## Engineering rules

- Commit with conventional prefixes (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`).
- `scripts/check.sh` (fmt, clippy with `-D warnings`, unit tests) and `scripts/e2e.sh` must pass before a chunk merges into `main`. A chunk that adds behaviour adds its e2e scenario to the suite. iOS changes also pass `scripts/e2e-ios.sh`, and Dockerfile or server packaging changes pass `scripts/e2e.sh --docker`.
- `crates/protocol` is shared by the server, desktop and iOS. Make additive changes; tell the other lanes about any change that breaks them.
- Keep the SQLite schema compatible with v2.8's Drizzle schema, whose migrations are copied in `crates/server/drizzle`. New tables and columns are additive and nullable or defaulted.
- Prefer the simplest code that meets the plan. No speculative configurability, no abstractions with one user.
- Hard design or library decisions go to a Fable (`anthropic/claude-fable-5-2`) or Astra (`openai/gpt-6.2-astra`) thread, with web research when picking a library.

## Reviews

Each chunk is reviewed by a different thread than the one that built it. **Reviews are proportional and do not chase edge cases.** Report only what a user or operator would plausibly hit: wrong behaviour against the plan or the old app's tests, auth and permission holes, data loss, crashes and panics on reachable input, leaks or unbounded growth in long-lived state, and missing e2e coverage of the chunk's main paths. Rank findings, give each a concrete fix, and keep must-fix items to about five; put the rest under optional. Do not ask for tests of trivial code, defensive handling of impossible states, or style changes that the formatter and clippy already cover.
