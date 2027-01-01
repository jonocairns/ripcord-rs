Ripcord is a self-hosted, Discord-like app: a Rust server that supervises LiveKit, a GPUI desktop app, and a SwiftUI iOS app over a UniFFI Rust core. [docs/plan.md](docs/plan.md) records what is deliberately in and out of scope.

`scripts/check.sh` enforces wire and schema compatibility, theme colours and links. When one of those checks fails, change the code, not the check's samples. This file holds only what the checks cannot.

## Where work runs

- Build each chunk in its own worktree: `git worktree add ../rc-<chunk> -b <chunk> main`. After merging, remove it and `$HOME/.cache/rc-target/rc-<chunk>`.
- iOS and macOS work runs on the Mac: `executor: runner`, `runner_id: macbook-pro-4-amp-app`, `working_directory: /Users/jono`, repo at `/Users/jono/ripcord-rs`. Run trusted code only there.
- Each coordinator runs at most two builder threads at a time.

## Building

- Before changing desktop or iOS UI, read [the theme guide](docs/theme.md).
- Hard design or library decisions go to a Fable (`anthropic/claude-fable-5-2`) or Astra (`openai/gpt-6.2-astra`) thread, with web research when picking a library.
- Before merge, run `scripts/suites.sh` against the PR base. Each selected suite needs a local or CI pass. Reuse an earlier pass on the same PR only if the intervening diff cannot affect that suite, including shared code, dependencies and test setup. If unsure, rerun it. Investigate new failures before merging. Report where each suite passed and why any earlier result still applies.

## Reviews

A different thread reviews each chunk than built it. Report only what a user or operator would plausibly hit, with at most about five must-fix items. Leave out style, tests of trivial code, and handling of impossible states.
