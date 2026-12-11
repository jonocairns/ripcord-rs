These rules cover the Rust port under `rust/`. Read `rust/docs/plan.md` for the scope, lanes, and definition of working, and `rust/docs/stack-decision.md` for why each library was chosen. Where this file conflicts with the root AGENTS.md, this file wins for `rust/`; the Bun, Biome, and Release Please rules there do not apply here.

## Where work runs

- All agents and threads run on the runner `macbook-pro-4-amp-app`, never in cloud orbs or Mac satellites. Start new threads with `executor: runner`, `runner_id: macbook-pro-4-amp-app`, and `working_directory: /Users/jono`, then work in absolute paths. The runner refuses other directories.
- `rust/port` is the integration branch, checked out at `/Users/jono/ripcord-rust`. Build each chunk in its own worktree: `git -C /Users/jono/ripcord-rust worktree add /Users/jono/rc-<chunk> -b rust/<chunk> rust/port`. Remove the worktree after merging.
- Run cargo through Nix from the worktree root, for example `nix develop -c cargo test --manifest-path rust/Cargo.toml`.

## Disk and CPU

The disk has about 55 GB free, and there are 12 cores and 48 GB of RAM. **Give each worktree of the `rust/` workspace its own target directory**, `CARGO_TARGET_DIR=/Users/jono/.cache/rc-target/<worktree-dir-name>`, which `check.sh` and `e2e.sh` use by default. Worktrees of the same workspace get the same artifact names, and Cargo judges freshness by file times, so a shared directory silently builds one worktree against another's sources. Delete a chunk's target directory when its worktree is removed. Standalone crates with their own names, such as the spikes under `rust/spikes/`, may keep sharing a lane directory:

- Desktop spikes: `CARGO_TARGET_DIR=/Users/jono/.cache/rc-target/desktop`
- iOS builds outside the workspace: `CARGO_TARGET_DIR=/Users/jono/.cache/rc-target/ios`

Each coordinator runs at most two builder threads at a time. Check `df -h /Users/jono` before a first heavy build and stop to report when under 15 GB is free.

## Engineering rules

- Commit with conventional prefixes (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`).
- `rust/scripts/check.sh` (fmt, clippy with `-D warnings`, unit tests) and `rust/scripts/e2e.sh` must pass before a chunk merges into `rust/port`. A chunk that adds behaviour adds its e2e scenario to the suite.
- `protocol` is shared. Make additive changes in your chunk; tell the other lane's coordinator about any change that breaks them.
- Keep the SQLite schema compatible with the current Drizzle schema (`apps/server/src/db/schema.ts`). New tables and columns are additive and nullable or defaulted.
- Prefer the simplest code that meets the plan. No speculative configurability, no abstractions with one user.
- Hard design or library decisions go to a Fable (`anthropic/claude-fable-5-2`) or Astra (`openai/gpt-6.2-astra`) thread, with web research when picking a library.

## Reviews

Each chunk is reviewed by a different thread than the one that built it. **Reviews are proportional and do not chase edge cases.** Report only what a user or operator would plausibly hit: wrong behaviour against the plan or the old app's tests, auth and permission holes, data loss, crashes and panics on reachable input, leaks or unbounded growth in long-lived state, and missing e2e coverage of the chunk's main paths. Rank findings, give each a concrete fix, and keep must-fix items to about five; put the rest under optional. Do not ask for tests of trivial code, defensive handling of impossible states, or style changes that the formatter and clippy already cover.
