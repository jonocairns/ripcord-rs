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

### 5. Logs help diagnose failures without recording conversations

Ripcord never persists IP addresses or substitute fingerprints, including in login and activity records. Use addresses in memory for connections and rate limits only. Exclude private content, filenames, URLs with secrets, credentials, invites and recovery material from logs. Keep diagnostics for at most 7 days and security events for at most 30 days. Explain that operators control external proxy logs and backups.

- [ ] Trigger a failure with distinctive dummy data. Diagnose it by operation and error code. Check records, client, server, LiveKit and container output for private values and IPs. Verify both retention limits.

## Small groups can contact the Owner directly

Keep permissions, rate limits, message deletion, kicks and bans. Document how to reach the Owner for abuse reports or account deletion even after losing access. Verify what Owner-assisted deletion removes before describing it to members. Signing out does not delete an account. History stays until deleted.

Defer disappearing messages, manual membership approvals, a moderation inbox, configurable filters, a separate moderation history, stored report evidence and a generated privacy page. Revisit moderation before promoting open communities. If timers ship later, keep DM timers under participant control. If reports ever retain copies, require explicit consent and delete evidence within 30 days.

## Each distribution stage has its own checks

| Stage | What must be ready |
| --- | --- |
| Private Preview | Test the five protections with private desktop builds and internal TestFlight. Public signing and store approval do not block testing. |
| Public Docker and desktop | Pass the five checks, applicable repository and packaged upgrade tests, and independent review. Publish verified packages through GitHub releases. Sign Windows builds, sign and notarise macOS builds, and publish signed checksums and image digests. Exclude private Preview settings and signing secrets. Provide a security contact, tested HTTPS setup and operator-managed encrypted backup and restore instructions, including invalidating restored sessions. |
| Public iOS | Before App Store submission, verify the same protections on iOS plus in-app account deletion distinct from leaving, reporting, blocking, filtering, timely moderation, privacy disclosures and a published contact. |

The first public release requires no v2.8 migration, compatibility or rollback project. Existing data stays untouched. E2EE, a built-in backup service, minimum client versions and automatic updates remain out of scope.
