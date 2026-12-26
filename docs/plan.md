# Ripcord Rust port plan

These are the scope decisions that the code cannot show. The first build is finished: [feature-parity.md](feature-parity.md) ranks what comes next, [stack-decision.md](stack-decision.md) says why each library was chosen, and [PRD.md](../PRD.md) sets the security and privacy requirements.

## Kept from v2.8

- The SQLite schema, so rolling back means starting the old server. `crates/server/src/db.rs` tests this.
- Password hashes and accounts. The e2e suite signs in to a v2.8 database.
- `/public/<name>`, because stored messages link to it. A link alone no longer grants access to an attachment.
- Permission, voice visibility and message behaviour. The old `apps/server/src/routers/__tests__` in `jonocairns/ripcord` is the reference when behaviour is in doubt.

The WebSocket protocol is new and has no event replay: a reconnecting client takes a fresh `ready` snapshot. `crates/protocol` documents it.

## Left out

The served browser client, threads, expiring attachment links, plugins, IPTV, server self-update, Sentry, and the activity-log viewer. The server still writes the activity log. [iOS voice alerts](self-hosting.md#optional-ios-voice-alerts) were added after v1 and are optional.

The [message threads PRD](threads/PRD.md) proposes bringing threads to text channels and DMs after the initial port. It describes a design, not a shipped capability.

## Memory budgets

Chase these only as far as the budget, not further. [memory.md](memory.md) and [c3-desktop-voice.md](c3-desktop-voice.md#measured-on-this-mac) have the measurements.

| Scenario | Budget |
| --- | --- |
| Server alone, idle with a small community | 40 MB RSS |
| Server plus LiveKit, 8 participants and two 1080p shares | 150 MB RSS combined |
| Desktop idle in a text channel | 150 MB |
| Desktop while scrolling or otherwise drawing frames | 250 MB |
| Desktop in a five-person call watching one 1080p share, with the macOS video decoder service | 250 MB |

The desktop budgets apply at a window of about 1280x820 points. GPU drawables grow with the window's pixels in any GPU-drawn app, so record maximized figures but do not gate on them.
