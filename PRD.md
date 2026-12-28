# Ripcord security and privacy

**Make Ripcord safe for a group of friends to run on the internet.** Anyone can download the server. New communities require an invite by default. The first public release targets small groups that trust their host and can contact their Owner directly.

The **operator** runs the host. An **Owner** manages the community in the app and can reset credentials. No role grants a DM viewer. Before sign-in and in settings, show the server address and this notice:

> The operator can read messages, including DMs, and open files. Calls are encrypted between your device and the media server. Ripcord doesn’t provide end-to-end encryption.

## Five protections gate public self-hosting

### 1. Clients connect only to trusted servers over HTTPS

Require HTTPS/WSS for sign-in, refresh, chat, files and call signalling, including LAN and Preview. Keep WebRTC transport encryption. Default bare addresses to HTTPS. Never bypass certificate checks, downgrade to HTTP or forward credentials to another server. Only isolated development and test clients may use HTTP.

- [ ] Connect through both private and public setups. A bad certificate stops sign-in without losing the saved session. A valid replacement restores access.

### 2. Operators control setup and invitations

Give the operator a short-lived, single-use way to establish the first Owner or recover a locked-out sole Owner. Keep secrets out of logs. Default invites to one use and seven days. Owners can revoke invites or explicitly open registration.

- [ ] Set up a fresh server and recover its Owner with registration closed. Reject registration without an invite and with a used, expired or revoked default invite. Verify that a fresh invite works.

### 3. Members can cut off a lost device

Use Windows Credential Manager, macOS and iOS Keychain, or Linux Secret Service. Keep accounts, servers and Preview separate. Move desktop tokens out of `session.json` and verify the secure copy before removing the old credentials. Never save passwords or fall back to a token file. If storage is locked, allow retry. If unavailable, offer an in-memory session until the app closes.

Ordinary sign-out clears that device’s credentials and revokes its refresh session when online. **Sign out everywhere**, password changes and Owner resets invalidate previous sessions immediately and disconnect chat and calls. Keep two-factor authentication (2FA), recovery codes and login limits. Only Owners can reset another member’s password or 2FA. Require fresh authentication, force a password change after a password reset and tell the affected member who performed the reset and when.

- [ ] Verify sign-in, refresh and restart on each shipping platform, including locked storage. Revoke two devices during a call. Neither old session can reconnect or refresh.

### 4. Losing access also cuts off file downloads

Check the signed-in reader’s current channel or DM access on the server for messages, attachments, thumbnails and partial downloads. A copied URL alone grants nothing. Keep public profile and branding assets separate. Preserve seeking and upload quotas.

- [ ] Remove a reader’s access mid-session. Their saved link and subsequent range requests fail, including after reconnect. Another authorised reader can still play and seek through the file.

### 5. OpenTelemetry must explain normal interactions and failures without recording conversations

Desktop, iOS and the server must use OpenTelemetry traces and structured logs. **Clients send approved events to the Ripcord API.** By default, the API writes client and server events to the console as JSON lines. An operator should be able to distinguish a rejected voice join from a successful join where the client never received audio using only the API container’s logs.

**Failure diagnosis comes first.** At normal log levels, preserve the last successful stage, failed stage, specific reason code, elapsed time, retry count and final outcome for each failed action. Sample routine successes first if necessary. Preserve evidence of a failure even if a retry succeeds. If a client disappears, distinguish missing evidence from a confirmed cause.

| Interaction | What to distinguish |
| --- | --- |
| Sign in, refresh, reconnect and sign out | Authentication, connection and initial state loading, including retries and timeouts. |
| Open a channel or DM, load history, send, edit, delete or react | Client request, server handling and acknowledgement or refusal. |
| Upload and download | Transfer time, quota rejection, loss of access and interrupted transfers. |
| Join, leave or reconnect to voice, publish or watch a camera or screen | Permission check, capture start, media connection, publication or subscription, first audio or video received and playback start. |
| Mute, deafen, change a device or adjust the mix | Whether the client applied the change or fell back. Record one result per committed change, never slider movement, keystrokes or media frames. |
| Server operations | HTTP and WebSocket request results, permission and rate-limit decisions, database delays, LiveKit restarts and recovery, file cleanup and dropped diagnostic batches. |

Allow timestamps, severity, fixed operation and stage names, source, component, platform, release, outcome, safe error code, duration and bounded counts for these interactions. Correlate logs and spans with fresh random trace and span IDs scoped to one action. Never reuse them to follow a person across actions.

**The only identity context allowed is the authenticated username and the relevant channel ID.** The server may add `username` from the signed-in account and `channel_id` from the operation when useful. Never record what someone typed into a failed sign-in. Usernames can identify people, so treat these logs as personal data.

Apply the allowlist before writing locally or exporting, including SDK resource attributes and exception events. Validate values as well as field names. Reject unknown fields and arbitrary text, including raw errors. Exclude display names, channel names, internal user IDs, session IDs, device labels, DM and message IDs, hashes of identifiers, hostnames, addresses, URLs, paths, headers, payloads and media. Keep the same rules at debug level. Do not forward security audit rows as telemetry.

Operators can forward [Docker logs](docs/diagnostics.md#client-and-server-events-in-docker-logs) to any logging system without changing Ripcord. No additional service or configuration is required for diagnosis.

Ripcord never persists IP addresses or substitute fingerprints, including in login and activity records. Use addresses in memory for connections and rate limits only. Exclude private content, filenames, credentials, invites and recovery material from logs and traces. Keep diagnostics for at most 7 days and security events for at most 30 days. Explain that operators control retention of container output, forwarded logs, proxy logs and backups.

- [ ] Use `docker logs ripcord` to trace a successful send, a refused send and a slow voice join from each client. Starting with time, username and channel ID, find both sides by trace ID and identify the slow or failing stage. Verify unrelated actions have different trace IDs.
- [ ] At default log levels, distinguish an access refusal, an audio output failure after a successful join and a timeout followed by recovery. Have someone diagnose each from the API console logs alone without telling them which fault was injected.
- [ ] Verify an authenticated channel action can include the correct username and channel ID. Check that a client cannot impersonate another username in logs and a failed sign-in never records the submitted name.
- [ ] Use distinctive dummy identities, messages, filenames and secrets. Check stored records and output from clients, server, LiveKit and Docker for private values, IPs and unexpected fields. Verify both retention limits.
- [ ] Reject malformed, oversized and unauthenticated batches without logging their contents. Verify queued records never follow an account or server switch. Rate-limit diagnostic batches during a call and confirm chat and audio continue, memory stays bounded and the API logs summarise dropped events.

## Small groups can contact the Owner directly

Keep permissions, rate limits, message deletion, kicks and bans. Document how to reach the Owner for abuse reports or account deletion even after losing access. Verify what Owner-assisted deletion removes before describing it to members. Signing out does not delete an account. History stays until deleted.

Defer disappearing messages, manual membership approvals, a moderation inbox, configurable filters, a separate moderation history, stored report evidence and a generated privacy page. Revisit moderation before promoting open communities. If timers ship later, keep DM timers under participant control. If reports ever retain copies, require explicit consent and delete evidence within 30 days.

## Each distribution stage has its own checks

Release Windows, macOS and Docker independently. Each public release needs the five protections, applicable repository and packaged upgrade tests, independent review, a security contact, tested HTTPS setup and [tested encrypted backup and restore instructions](docs/self-hosting.md#encrypt-a-stopped-snapshot) that invalidate restored sessions. Publish verified packages through GitHub releases. Exclude private Preview settings and signing secrets.

| Stage | What must be ready |
| --- | --- |
| Private Preview | Test the five protections with private desktop builds and internal TestFlight. Public signing and store approval do not block testing. |
| Public Windows x64 | Sign the app and installer, publish the installer and verify its signed checksum through the live update feed. |
| Public macOS | Sign and notarise the app and publish signed checksums. |
| Public Docker | Publish signed checksums and image digests. |
| Public iOS | Before App Store submission, verify the same protections on iOS plus in-app account deletion distinct from leaving, reporting, blocking, filtering, timely moderation, privacy disclosures and a published contact. |

The first public release requires no v2.8 migration, compatibility or rollback project. Existing data stays untouched. Only [installed stable Windows x64 builds](docs/windows-updates.md) receive verified automatic updates. Preview, portable ZIPs, macOS and Linux upgrade manually. E2EE, a built-in backup service and minimum client versions remain out of scope.
