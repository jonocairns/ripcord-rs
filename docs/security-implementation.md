# Ripcord security implementation plan

Deliver the [five approved protections](../PRD.md) in six independently reviewed changes. Start with Owner setup and desktop credentials. Together they remove secrets from startup output and ordinary files without waiting for deployment changes.

## One coordinator integrates two lanes

The root coordinator records the base commit, assignments, dependencies, review decisions and test results. Two Astra lane leads own server operations and client access respectively. Each lead builds its assigned slice or delegates it to one builder, never both. Use **GPT-6.3 Astra, high** (`openai/gpt-6.3-astra`) for implementation and a fresh **Claude Fable 5.2, high** (`anthropic/claude-fable-5-2`) thread per review. Limit the project to two active builders total, one heavy build per machine. Use subagents for bounded read-only work such as tracing consumers or checking test output.

At kickoff, compare local `main` with `origin/main` and record one current base. Give each thread the approved PRD and plan from `docs/security-prd`. The archived `e2ee` branches contain a different PRD and worktree rules. Leave those branches out of the candidate.

Create a separate `rc-<chunk>` worktree and branch from local `main` per change. Layer reviewed prerequisite commits onto dependent branches before starting them. Assemble the candidate on a local integration branch, keeping `main` untouched. Transfer unpushed commits by Git bundle between runners and verify matching SHAs. A thread message alone does not transfer code.

At kickoff, Jono and the coordinator identify a private Preview hostname and check availability of Windows signing and Apple Developer ID credentials. The first rollout should use a publicly trusted certificate for a privately reachable hostname. Chat uses bundled roots, so successful sign-in with a locally installed CA alone does not establish chat or voice trust. Test all three. Signing gates public packages only. No infrastructure changes are needed to start development.

## Three waves keep shared edits separate

| Wave | Server operations lead | Client access lead |
| --- | --- | --- |
| 1 | A · Owner setup and invites | B · Desktop credentials |
| 2 | C · Private diagnostics after A | D · HTTPS and notice after A + B |
| 3 | E · Session revocation after C + D | F · File access after D and agreement on E’s session contract |

Each lead owns their feature end to end, including client changes and tests. Before parallel work, name one writer per shared file. A owns setup fixtures and desktop admin settings, B owns session persistence. C owns diagnostic output, D owns client networking and Preview configuration. E owns token refresh, session state, account UI and UniFFI session bindings. F owns the file route and media loaders. Agree how loaders obtain current credentials before F starts. If the same file needs both changes, queue the second edit on the reviewed first commit.

### Wave 1 removes the two existing secret handoffs

A starts with a shared test setup helper. Today the suites register by signing in with a new name and repeatedly claim ownership. Establish one human Owner per fresh server, then explicitly open registration for unrelated tests or issue invites. Update the native, Docker, desktop and iOS fixtures plus memory and voice examples. A owns `crates/desktop/tests/flows.rs` first. B can implement storage concurrently and take the reviewed fixture commit before editing those flows.

- A · `sec-setup` (PRD 2). Use an operator command that returns a short-lived, single-use setup or recovery credential directly to its caller. Support the first human Owner before any invite exists. Retire both the reusable ownership token and rotated seed password from `crates/server/src/main.rs` output. Keep registration invite-only by default and make invites single-use for seven days unless configured otherwise. Update desktop settings and hosting instructions. Test fresh setup, sole-Owner lockout, credential reuse, invite expiry and revocation, and explicit open registration. Verify Owner-assisted deletion and document contact and removal behaviour.
- B · `sec-store` (PRD 3). Move desktop secrets out of `session.json` through `store.rs`, `connect.rs` and `chat.rs`. Verify the secure write before removing old credentials. Exercise refresh, restart, locked storage, memory-only use, account/server separation and Preview isolation. Headless flows use a test-only in-memory store across simulated restarts. Check that packaged apps cannot select it. Verify native stores separately, including existing iOS Keychain behaviour and macOS session access across two different packaged builds.

### Wave 2 protects connections and diagnostics

- C · `sec-logs` (PRD 5). Keep IP-based rate limiting in memory. Remove persisted addresses and fingerprints from login and activity writes. Check app, server, LiveKit and container output with distinctive dummy values, including setup and error paths. Preserve actionable error codes. Test the 7-day diagnostics and 30-day security cutoffs with controlled timestamps. Distinguish app retention from operator-managed proxy and container logging.
- D · `sec-https` (PRD 1). Enforce trusted HTTPS/WSS in the shared client, desktop, iOS and call signalling. Show the server and trust notice before sign-in and in settings. Test a private and a public hostname, invalid and renewed certificates, saved HTTP addresses and redirects without forwarding credentials. Keep HTTP confined to isolated test clients and internal service hops. C owns replacing logged-address discovery with port-only discovery in both native and iOS suites. D keeps loopback test allowances out of production packages.

**Preview dependency:** `docs/preview.md` specifies a LAN HTTP address and `scripts/preview/receive.sh` checks that exact package value. D rehearses the receiver, packaging checks and runbook against a disposable setup. Before any `main` push that ships HTTPS enforcement, get Jono’s approval to provision the private endpoint, install the reviewed receiver on Tycho and change `RIPCORD_PREVIEW_URL`. A push cannot update Tycho’s installed receiver. Verify certificate trust, chat, downloads and a call on desktop and iOS before retiring the old deployment. Keep Preview private. A failed check stops rollout; never relax client trust.

### Wave 3 makes access changes effective immediately

- E · `sec-sessions` (PRD 3). Reuse credential rotation, gateway disconnect and LiveKit eviction for Sign out everywhere, password changes and Owner resets. Require fresh Owner authentication, notify the affected user and preserve 2FA and recovery codes. Wire desktop and iOS through the shared client. Test ordinary sign-out versus revoking two devices during a call, stale refresh, reconnect and another unaffected account.
- F · `sec-files` (PRD 4). Replace link-only message access in `file_routes.rs` and `chat.rs` with current reader checks, including GET, HEAD, thumbnails and ranges. Update desktop and iOS loaders together. Preserve public avatars, branding, seeking and quotas. Test a copied link, permission removal during playback, reconnect and another authorised reader. Check DM membership for messages. `rpc/directs.rs` currently rejects DM attachments; keep that restriction.

## Run each check on the machine that can prove it

- Rocinante (`rocinante-amp-app`): use Ubuntu WSL at `/home/jonoc/ripcord-rs` for Git, Nix, portable Rust and desktop development. Run Cargo through `nix develop -c` from the assigned worktree. Use native Windows with MSVC for Credential Manager and packaged Windows checks. WSL proves Linux behaviour only. Require a real Secret Service desktop session before publishing Linux packages, independently of Windows and macOS.
- Mac (`macbook-pro-4-amp-app`): use `executor: runner`, `working_directory: /Users/jono`, repo `/Users/jono/ripcord-rs`. Verify Xcode, XcodeGen, Rust iOS targets and available simulators. Run macOS Keychain and packaged desktop checks here. Queue iOS simulator runs on the exact candidate. Record locked-device checks separately when they need a physical phone.
- Before heavy work check the target volume, `/nix` where applicable and the Windows drive backing WSL. Stop below 15 GB free. Use each worktree’s own target directory, separate from native Windows builds. Clean up only after merge.

## Fable reviews the exact change before integration

For each chunk, give a separate read-only Fable thread the base and head SHAs, PRD section, intended behaviour and actual test evidence. Ask for realistic failures affecting members or operators, with a scenario, source location, impact and smallest fix. Prioritise leaks, lost access, data loss, broken recovery and missing main-path coverage. Limit blockers to about five. Skip speculative edge cases and style. The Astra builder fixes accepted findings and reruns affected checks. Fable rechecks the revised head.

Each behaviour change adds an e2e scenario. Require `scripts/check.sh` and `scripts/e2e.sh` before merge, plus `scripts/e2e.sh --docker` for packaging and `scripts/e2e-ios.sh` for iOS. Keep existing fixture coverage passing without taking on a v2.8 migration project. Record missing native evidence as open.

On the combined candidate rerun all four suites. Exercise fresh setup, invite, sign-in, refresh, file playback, access removal and lost-device revocation in one two-device session. Inspect records and output again after the final changes. A fresh Fable reviewer checks interactions across the six changes. Report the candidate SHA, evidence, unresolved risks and Preview prerequisites for approval. A push to `main` can deploy Preview and upload TestFlight builds. Implementation approval does not authorise merging, pushing to `main`, changing Tycho or publishing builds.

Public distribution follows separately: verify signed packages and image digests, rehearse encrypted backup and restore with session invalidation, and publish a security contact. App Store deletion and moderation work remains a later stage. The [PRD](../PRD.md) defines those release checks and the deferred features.
