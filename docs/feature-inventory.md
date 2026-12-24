# Ripcord feature inventory for the Rust port

This is the original v2.8 inventory. See [Ripcord v2.9 feature parity](feature-parity.md) for what the Rust apps support and which gaps to close first.

The source checkout was read on 2026-12-11. All paths are relative to the repo root. "Perm" means a
global `Permission` checked with `ctx.needsPermission`. "ChPerm" means a `ChannelPermission`
checked with `ctx.needsChannelPermission`. "Owner" means `requireOwner`
(`apps/server/src/routers/users/require-owner.ts`).

## 1. Data model (`apps/server/src/db/schema.ts`, SQLite via Drizzle)

All timestamps are integer epoch milliseconds. All ids are autoincrement integers unless noted.

| Table | Columns that matter |
| --- | --- |
| `settings` (single row) | `name`, `description`, `password` (server join password, argon2), `serverId` (unique), `secretToken` (sha256 of the ownership-claim token), `authTokenSecret` (JWT signing secret), `logoId`→files, `allowNewUsers`, `storageUploadEnabled`, `storageQuota`, `storageUploadMaxFileSize`, `storageSpaceQuotaByUser`, `storageOverflowAction` (`delete`/`prevent`), `enablePlugins` |
| `files` | `name` (unique, the on-disk name), `originalName`, `md5`, `userId` (no FK), `size`, `mimeType`, `extension` |
| `users` | `identity` (unique login name), `password` (argon2), `name` (display name), `avatarId`/`bannerId`→files, `bio`, `bannerColor`, `banned`, `banReason`, `bannedAt`, `presenceStatus` (`online`/`away`), `totpSecret` (encrypted), `totpRecoveryCodes` (JSON), `tokenVersion` (bumping it revokes access tokens), `mustChangePassword`, `lastLoginAt` |
| `roles` | `name`, `color`, `isPersistent` (cannot be deleted), `isDefault` (assigned on registration). Role id 1 is the Owner role (`OWNER_ROLE_ID`, `packages/shared/src/statics/index.ts`) |
| `user_roles` | PK (`userId`, `roleId`), cascades on both sides |
| `role_permissions` | PK (`roleId`, `permission` string) |
| `categories` | `name`, `position` |
| `channels` | `type` (`TEXT`/`VOICE`), `name`, `topic`, `private`, `fileAccessToken` (unique, used for the attachment HMAC), `fileAccessTokenUpdatedAt`, `voiceBitrate` (64k/96k/128k, default 96000), `voiceDtx`, `position`, `categoryId`→categories (cascade) |
| `channel_role_permissions` | PK (`channelId`, `roleId`, `permission`), `allow` bool |
| `channel_user_permissions` | PK (`channelId`, `userId`, `permission`), `allow` bool |
| `messages` | `content` (sanitized HTML), `userId`, `channelId` (cascade), `editable`, `metadata` (JSON `TMessageMetadata[]` link previews), `createdAt`, `updatedAt` |
| `message_files` | PK (`messageId`, `fileId`). This table is the only link between a file and a channel |
| `message_reactions` | PK (`messageId`, `userId`, `emoji`), `fileId` (set for custom emoji) |
| `emojis` | `name` (unique), `fileId`→files, `userId` |
| `channel_read_states` | PK (`userId`, `channelId`), `lastReadMessageId`, `lastReadAt` |
| `invites` | `code` (unique), `creatorId`, `maxUses`, `uses`, `expiresAt` |
| `refresh_tokens` | `userId`, `tokenHash` (sha256, unique), `expiresAt`, `revokedAt`, `replacedByTokenHash` (rotation chain) |
| `logins` | `userId`, `userAgent`, `os`, `device`, `ip`, geo-IP fields (`city`, `region`, `country`, `loc`, `org`, `postal`, `timezone`) |
| `activity_log` | `userId`, `type` (`ActivityLogType`, `packages/shared/src/logs.ts`), `details` JSON, `ip` |
| `voice_alert_devices` | PK (`userId`, `deviceId`), `deviceToken` (APNs), `refreshSessionId`→refresh_tokens, `channelIds` JSON |
| `plugin_data` | `pluginId` (text PK), `enabled`, `settings` JSON |

**Relationships.** There is a single server (guild): no guild table, and there is no DM or group
DM concept. Categories contain channels. Channels contain messages. Messages link to files through
`message_files` and to `message_reactions`. Users have roles through `user_roles`. Roles have
permissions through `role_permissions`. Channel overrides are stored per role and per user. A file
with no referencing row (message, avatar, banner, emoji, logo) is orphaned and is removed by the
cron job.

## 2. Server API surface

### Wire format and connection

- **Transport.** tRPC v11 runs over a single WebSocket on the HTTP port (`apps/server/src/utils/wss.ts`,
  `apps/client/src/lib/trpc.ts`). The client connects to `ws(s)://<host>/?connectionParams=1`. It
  then sends `{"method":"connectionParams","data":{"token","clientInstanceId"}}` as its first message.
  After that it sends tRPC JSON-RPC frames: `{id, method: "query"|"mutation"|"subscription"|"subscription.stop", params:{path, input}}`.
  Responses have the shape `{id, result:{type:"data"|"started"|"stopped", data}}`. The server can send
  `{method:"reconnect"}` before a graceful shutdown.
- **Keep-alive.** Text frames `PING` and `PONG` are used. The server pings every 30 s with a 10 s
  timeout. The iOS client reimplements the whole protocol by hand in `apps/ios/Ripcord/RPCClient.swift`,
  which is a useful minimal reference.
- **No transformer.** `initTRPC.context<Context>().create({ isDev })` in `apps/server/src/utils/trpc.ts`
  sets no transformer (no superjson), so payloads are plain JSON. Inputs can optionally be wrapped in
  a trace envelope `{__ripcordTrace, input}` (`traceEnvelopeSchema`).
- **Auth handshake.**
  1. `createContext` verifies the JWT from `connectionParams` and rejects users who are banned.
  2. The client calls `others.handshake` (public). It returns `{handshakeHash, hasPassword}`.
  3. The client calls `others.joinServer({handshakeHash, password?})`. This marks the context
     `authenticated`, adopts a pending voice seat, and returns the full initial snapshot:
     categories, visible channels, users with status, roles, emojis, public settings,
     `channelPermissions`, `readStates`, `voiceMap`, `externalStreamsMap`, plugin commands, and
     version flags (`apps/server/src/routers/others/join.ts`).
- **Per-call checks.** Every protected call re-checks `tokenVersion` and ban status
  (`assertSessionIsValid`). If `mustChangePassword` is set, only `users.updatePassword` is allowed.
- **Token refresh.** The access token is an HS256 JWT `{userId, tokenVersion}` that lasts 1 day.
  The refresh token is opaque, lasts 30 days, and rotates on every use. Reuse after a 10 s grace
  window counts as theft and revokes the whole token family (`apps/server/src/http/auth-tokens.ts`,
  `refresh.ts`). On an auth failure the client calls `POST /refresh` and then `reconnectTRPC()` to
  open a new socket (`docs/voice/websocket-auth-refresh-recovery.md` records one ownership gap that
  remains open).
- **Close codes.** `KICKED=4000`, `BANNED=4001`, `SERVER_SHUTDOWN=4002`. Any other code is treated
  as recoverable (`packages/shared/src/statics/index.ts`).
- **Rate limits.** `rateLimitedProcedure` applies in-memory limits per user or per IP.

### HTTP endpoints (`apps/server/src/http/index.ts`)

| Method + path | Purpose |
| --- | --- |
| `GET /healthz` | Readiness check: the DB ping and mediasoup worker state. Returns 200 or 503 |
| `GET /info` | Public server info: id, version, name, description, logo, `allowNewUsers`, client Sentry/tracing config |
| `POST /login` | `{identity, password, invite?}`. Unknown identities are auto-registered when registration is open or the invite is valid. Returns `{token, refreshToken}` or `{requires2fa, challengeToken}`. Limited per IP |
| `POST /verify-2fa` | Takes the challenge token plus a TOTP code or recovery code and returns the token pair |
| `POST /refresh` | Rotates the refresh token and returns a new pair |
| `POST /logout` | Revokes the refresh token |
| `POST /upload` | Raw streamed body. Headers: `x-token`, `x-file-name`, `x-file-type`, `content-length`. Requires `UPLOAD_FILES`, max size, storage enabled, 60/min, and at most 4 concurrent uploads. Returns a temporary file id |
| `GET/HEAD /public/<name>` | Serves stored files with Range support. Message attachments in private channels require `?accessToken=` (an HMAC over fileId and the channel's `fileAccessToken`). Avatars, banners, emojis and the logo are public with immutable caching |
| `GET /*` | Serves the built web client (`INTERFACE_PATH`). In development it redirects to Vite |

### tRPC routers (`apps/server/src/routers/index.ts`)

Every procedure needs an authenticated session (`protectedProcedure`) except `others.handshake` and
`others.joinServer`.

**others**
- `handshake` (query, public): returns the handshake hash and whether a server password is set.
- `joinServer` (query): password check, then the full snapshot described above. Emits `USER_JOIN`
  and enqueues the login and activity-log writes.
- `getSettings` / `updateSettings` / `changeLogo`: Perm `MANAGE_SETTINGS`. Settings cover name,
  description, password, `allowNewUsers`, storage options and `enablePlugins`.
- `getStorageSettings`: Perm `MANAGE_STORAGE`.
- `getUpdate` / `updateServer`: Perm `MANAGE_UPDATES`. The server updates itself from GitHub
  releases through BunUpdater. This is disabled in Docker (`apps/server/src/utils/updater.ts`).
- `useSecretToken`: claims the Owner role with the secret token (5 tries per 15 min).
- `onServerSettingsUpdate` (subscription).

**users**
- `update` (name, bannerColor, bio), `changeAvatar`, `changeBanner`, `setStatus` (online/away):
  apply to the caller's own account.
- `updatePassword`: needs the current password. The 2FA calls `totpStatus`,
  `totpGenerateSetup`, `totpConfirmSetup`, `totpDisable` and `totpRegenerateRecoveryCodes` also
  apply to the caller's own account; the password-protected ones go through
  `passwordCheckProcedure`.
- `getAll`, `getInfo` (logins, files and messages, filtered by channel visibility), `kick`, `ban`,
  `unban`, `addRole`, `removeRole`: Perm `MANAGE_USERS`, and the target must not be an Owner unless
  the caller is an Owner. Granting a role also requires holding all of that role's permissions
  (`assert-can-grant-role.ts`).
- `delete`, `resetPassword`, `resetTotp`: Owner only.
- Subscriptions: `onJoin`, `onLeave`, `onUpdate`, `onCreate`; `onDelete` requires `MANAGE_USERS`.

**channels**
- `add`, `update` (name, topic, private, voiceBitrate, voiceDtx), `delete`, `get`, `reorder`,
  `rotateFileAccessToken`: Perm `MANAGE_CHANNELS`. For private channels the caller also needs ChPerm
  `VIEW_CHANNEL`.
- `getPermissions`, `updatePermissions`, `deletePermissions`: Perm `MANAGE_CHANNEL_PERMISSIONS`
  (plus `VIEW_CHANNEL` on private channels).
- `markAsRead`: ChPerm `VIEW_CHANNEL`.
- Subscriptions: `onCreate`, `onDelete`, `onUpdate`, `onPermissionsUpdate`, `onReadStateUpdate`,
  `onReadStateDelta`, `onFileAccessChange`.

**categories**
- `add`, `update`, `delete`, `get`, `reorder`: Perm `MANAGE_CATEGORIES`. Delete cascades to the
  category's channels, so it also needs `MANAGE_CHANNELS`.
- Subscriptions: `onCreate`, `onDelete`, `onUpdate`.

**messages**
- `send`: Perm and ChPerm `SEND_MESSAGES`, rate-limited. Input is `{content (HTML), channelId, files: tempIds[]}`.
- `edit`: author or `MANAGE_MESSAGES`, plus ChPerm `SEND_MESSAGES`. Refused when `editable=false`.
- `delete`: author or `MANAGE_MESSAGES`, plus ChPerm `VIEW_CHANNEL`.
- `get`: ChPerm `VIEW_CHANNEL`. Cursor paging on `createdAt`, up to 100 per page.
- `toggleReaction`: Perm `REACT_TO_MESSAGES` plus `VIEW_CHANNEL`, 120/min.
- `signalTyping`: Perm and ChPerm `SEND_MESSAGES`.
- Subscriptions: `onNew`, `onUpdate`, `onDelete`, `onTyping`.

**files**
- `delete`: the message author or `MANAGE_MESSAGES`.
- `deleteTemporary`: deletes the caller's own temporary upload.
- `refreshAccessTokens({fileIds ≤100})`: re-signs attachment links for channels the caller can view.

**emojis**
- `add`, `update`, `delete`, `getAll`: Perm `MANAGE_EMOJIS`. Clients receive emojis through the
  join snapshot.
- Subscriptions: `onCreate`, `onUpdate`, `onDelete`.

**roles**
- `add`, `update` (the caller can grant only permissions they hold), `delete`, `setDefault`,
  `getAll`: Perm `MANAGE_ROLES`.
- Subscriptions: `onCreate`, `onUpdate`, `onDelete`.

**invites**
- `add` (`maxUses` 0–100, `expiresAt`, custom `code`), `delete`, `getAll`: Perm `MANAGE_INVITES`.

**voice** (all calls need Perm `JOIN_VOICE_CHANNELS`)
- `join` and `restoreOrJoin` (with `reconnectAttemptId`). Both are rate-limited and need ChPerm
  `JOIN`. Input is `{channelId, state, mutationSeq}`. They return `routerRtpCapabilities`,
  `existingProducers` and the seat binding (`bootstrap.ts`).
- `leave`, `updateState` (mic/sound muted, webcam, screen, gated by `SPEAK`, `WEBCAM` and
  `SHARE_SCREEN`), `updateActivity` (speaking, needs `SPEAK`).
- `createProducerTransport`, `connectProducerTransport`, `createConsumerTransport`,
  `connectConsumerTransport`.
- `produce({transportId, kind: StreamKind, rtpParameters})`: needs `SPEAK` for audio, `WEBCAM` for
  video, and `SHARE_SCREEN` for screen and screen audio.
- `consume({kind, remoteId, rtpCapabilities, paused})`, `resumeConsumer`, `closeConsumer`,
  `closeProducer`, `getProducers`.
- `restartProducerIce` and `restartConsumerIce`.
- `createAppAudioIngest`, `produceAppAudio`, `abortAppAudioIngest`: the PlainTransport and SRTP
  path for desktop app audio. Needs `SHARE_SCREEN`.
- `reportStreamEvents`: client stream diagnostics.
- `reconnectLab.*`: fault injection used only for testing.
- Subscriptions: `onJoin`, `onLeave`, `onUpdateState`, `onSessionReplaced`, `onNewProducer`,
  `onProducerClosed`, `onActivityUpdate`, `onStreamWatcherActivity`, `onTransportFailed`,
  `onAdd/Update/RemoveExternalStream`. These events are filtered by channel visibility.

**voiceAlerts**
- `get` and `set` register iOS APNs push alerts for the channels a user wants alerts from. The alert
  fires when someone joins one of those channels (`apps/server/src/utils/voice-alerts.ts`, `apns.ts`).

**plugins**
- `get`, `toggle`, `getLogs`, `getSettings`, `updateSetting`, `getCommands`, and the `onLog`
  subscription: Perm `MANAGE_PLUGINS`.
- `executeCommand` and the `onCommandsChange` subscription: Perm `EXECUTE_PLUGIN_COMMANDS`.

**iptv**
- `configure`, `remove`, `getConfig`, `getViewerConfig`, `listChannels`, `play`, `stop`,
  `setPinnedChannel`, `getStatus`, `onStatusChange`: **inert stubs**. They exist only so older
  desktop clients do not hit procedure-not-found errors (`apps/server/src/routers/iptv/index.ts`).

**telemetry**
- `reportTraces` and `reportDiagnostics`: clients upload OTLP JSON and diagnostics, 30/min per user.

### Server→client events (`packages/shared/src/events.ts`, payloads in `apps/server/src/utils/pubsub.ts`)

Each event is delivered through the matching `on*` subscription above:

- Messages: `newMessage`, `messageUpdate`, `messageDelete`, `messageTyping`.
- Users: `userJoin`, `userLeave`, `userCreate`, `userUpdate`, `userDelete`.
- Channels: `channelCreate`, `channelUpdate`, `channelDelete`, `channelPermissionsUpdate`,
  `channelReadStatesUpdate`, `channelReadStatesDelta`, `channelFileAccessChanged`.
- Voice: `userJoinVoice`, `userLeaveVoice`, `userVoiceStateUpdate`, `voiceSessionReplaced`,
  `voiceNewProducer`, `voiceProducerClosed`, `voiceActivityUpdate`, `voiceTransportFailed`,
  `voiceStreamWatcherActivity`, `voiceAdd/Update/RemoveExternalStream`.
- Emojis: `emojiCreate`, `emojiUpdate`, `emojiDelete`.
- Roles: `roleCreate`, `roleUpdate`, `roleDelete`.
- Categories: `categoryCreate`, `categoryUpdate`, `categoryDelete`.
- Server and plugins: `serverSettingsUpdate`, `pluginLog`, `pluginCommandsChange`.

The protocol has one subscription per event type, so a client opens about 50 subscriptions after
joining. A Rust port could replace this with a single gateway event stream, but that breaks
compatibility with shipped clients.

## 3. Permissions model (`packages/shared/src/statics/permissions.ts`, `apps/server/src/utils/permission-policy.ts`)

- **Global `Permission`** (role-level):
  - Member permissions: `SEND_MESSAGES`, `REACT_TO_MESSAGES`, `UPLOAD_FILES`,
    `JOIN_VOICE_CHANNELS`, `SHARE_SCREEN`, `ENABLE_WEBCAM`.
  - Admin permissions: `MANAGE_CHANNELS`, `MANAGE_CHANNEL_PERMISSIONS`, `MANAGE_CATEGORIES`,
    `MANAGE_ROLES`, `MANAGE_EMOJIS`, `MANAGE_SETTINGS`, `MANAGE_USERS`, `MANAGE_MESSAGES`,
    `MANAGE_STORAGE`, `MANAGE_INVITES`, `MANAGE_UPDATES`, `MANAGE_PLUGINS`,
    `EXECUTE_PLUGIN_COMMANDS`.
  - A user's permissions are the union of their roles' permissions. There is no role hierarchy or
    ordering and no deny at role level.
- **`ChannelPermission`**: `VIEW_CHANNEL`, `SEND_MESSAGES`, `JOIN`, `SPEAK`, `SHARE_SCREEN`,
  `WEBCAM`.
- **Resolution** (`hasChannelAccess`):
  - Public channels grant every channel permission. Overrides are ignored, and only the global
    permission applies.
  - Private channels require `VIEW_CHANNEL` and the requested permission. Each is resolved first
    from the user override (`allow` true or false wins) and otherwise from any role override with
    `allow=true`.
  - Most actions need both the global permission and the channel permission (for example, sending
    a message needs `SEND_MESSAGES` on both).
- **Owner.** Membership of role id 1 bypasses all checks, including private channel visibility. Only
  Owners can act on Owners, delete users, or reset passwords and 2FA. `MANAGE_USERS` does not reveal
  private channels.
- **Bans.** Banned users fail every check.
- **Private channels.** They are hidden from listings and event fan-out (`canViewChannel`,
  `voice-channel-visibility.ts`). Their attachments need a signed token. When visibility changes,
  the server pushes channel create and delete events for each affected user.

## 4. Auth and account lifecycle

- **Login and registration.** `POST /login` uses one form for both. With `allowNewUsers=false`, an
  unknown identity needs a valid invite (`consumeInvite`). New users get the default role and the
  display name `RipcordUser`. Passwords use argon2, and legacy hashes are upgraded on login.
  Limits: 5 per minute per IP, plus a per-account attempt limiter.
- **Server password.** An optional second password is checked at `joinServer`. It is separate from
  account passwords.
- **Tokens.** See §2. Bumping `tokenVersion` (password change, ban, credential reset) kills every
  access token, and `revokeUserSessions` closes the user's live sockets.
- **2FA (TOTP).** The secret is stored encrypted. Login returns a challenge token, and
  `/verify-2fa` accepts a TOTP code or a one-time recovery code. Setup, disable and regenerate
  require the current password. An Owner can reset another user's 2FA.
- **Invites.** A code with optional `maxUses` and `expiresAt` is consumed at registration and
  recorded as the `USED_INVITE` activity.
- **Ownership claim** (`docs/server-ownership.md`, `use-secret-token.ts`):
  1. The first start prints a secret token once; only its sha256 is stored.
  2. A signed-in user runs `useToken('<token>')` in the browser console. This calls
     `others.useSecretToken`, which adds the Owner role.
  3. Production seeds user 1 with random credentials. If user 1 still has the default `ripcord`
     password at startup, the server rotates it and revokes its sessions.
- **Kick, ban, delete.**
  - Kick closes all of the user's sockets with 4000 and blocks voice restore.
  - Ban sets `banned`, `banReason` and `bannedAt` and closes sockets with 4001; login then reports
    the ban reason.
  - Unban clears the ban.
  - Delete (Owner only) removes the user and cascades to their messages.
  - Kick is not a membership removal (there is no membership concept), so a kicked user can
    reconnect immediately.

## 5. Messaging

- **Format.** The web composer is TipTap (`apps/client/src/components/tiptap-input`) and sends
  HTML, not markdown. The server sanitizes it with `sanitize-html` using the shared allowlist
  (`MESSAGE_HTML_ALLOWED_ATTRIBUTES`, `MESSAGE_HTML_ALLOWED_SCHEMES`, dropped-content tags,
  `nestingLimit` 32, links forced to `target=_blank rel=noopener`) in
  `apps/server/src/helpers/sanitize-html.ts` and `packages/shared/src/helpers/message-html.ts`.
  Limits are 4000 text characters and `MESSAGE_MAX_HTML_LENGTH` of HTML. Custom emoji are embedded
  inline as `<img src=".../public/...">`. A Rust port must reproduce this allowlist exactly (for
  example with `ammonia`), or switch to markdown with a migration.
- **Attachments.**
  1. `POST /upload` stores a temporary file and returns its id.
  2. `messages.send({files:[tempIds]})` promotes the temporary file (`fileManager.saveFile`) and
     links it through `message_files`.
  3. Storage settings control the per-file maximum, per-user quota, server quota and overflow
     action (delete oldest or prevent). A 15-minute cron removes orphaned files.
- **File access tokens** (`docs/private-file-link-expiry.md`). Release N is implemented: payloads
  carry `accessToken=<hmac>` for attachments, `files.refreshAccessTokens` exists, and
  `channels.rotateFileAccessToken` invalidates links. `/public` currently enforces the token only
  for **private** channels (`apps/server/src/http/public.ts`). The roughly 24-hour expiry is
  release N+1 and is **not implemented**.
- **Reactions.** Each reaction is a (message, user, emoji) row. Unicode and custom emoji are both
  supported, and custom ones carry a `fileId`. The toggle publishes `messageUpdate`.
- **Edits and deletes.** Authors and `MANAGE_MESSAGES` holders can edit or delete. Edits set
  `updatedAt`. `editable=false` locks a message.
- **Typing.** `signalTyping` fans out an ephemeral `messageTyping` event. Nothing is stored.
- **Link previews.** `queues/message-metadata` fetches up to 5 URLs per message with address
  pinning (an SSRF guard) and an LRU cache, and stores the results in `messages.metadata`. The
  code says the previews are "stored but not published because no client reads them", so they are
  effectively unused today. The client renders some embeds itself (desktop
  `youtube-embed-referrer.ts`).
- **Threads.** These are **not implemented**. `docs/threads-architecture.md` is a design record
  (a thread would be a `channels` row with `parentChannelId` and `parentMessageId`), but no
  `parentChannelId` or `THREAD_*` symbol exists anywhere in `apps/` or `packages/`.
- **Read state.** `channel_read_states` holds the last read message per user and channel.
  `markAsRead` emits `channelReadStatesUpdate`; new messages emit `channelReadStatesDelta`
  (unread counts). The join snapshot includes `readStates`.
- **Emoji.** Custom server emoji (name plus image file) are managed by `MANAGE_EMOJIS`. The client
  has an emoji picker (`components/emoji-picker`) and the TipTap emoji extension.
- **Not present:** replies or quotes, pins, mentions with notification semantics (no server-side
  mention handling was found), search, DMs, message history export, and per-message permissions
  beyond author and moderator.

## 6. Voice and media

- **SFU.** mediasoup 3.19 runs as **one worker** with one `WebRtcServer` on a single UDP/TCP port
  (`SHARKORD_WEBRTC_PORT`) and IPv4/IPv6 listen infos with announced addresses
  (`apps/server/src/utils/mediasoup.ts`). There is one `Router` per voice channel
  (`apps/server/src/runtimes/voice.ts`). No TURN server is configured.
- **Codecs** (`defaultRouterOptions`, `runtimes/voice.ts`):
  - VP8.
  - VP9 profile 0.
  - H264 High `640034` (preferred) and Constrained Baseline `42e02a`, both packetization-mode 1.
  - Opus 48 kHz stereo with in-band FEC and DTX.
  - Every video codec starts at `x-google-start-bitrate` 2500.
  - The per-channel `voiceBitrate` and `voiceDtx` settings are stored by the server, and the
    client applies them to its Opus producer (`apps/client/src/components/voice-provider/audio-producer-config.ts`).
- **Stream kinds** (`StreamKind`, `packages/shared/src/types.ts`): `audio` (mic), `video` (webcam),
  `screen`, `screen_audio` (system or app audio that travels with a share), and `external_audio` /
  `external_video` (plugin-injected streams over a PlainTransport, `plugins/index.ts`
  `actions.voice.createStream`).
- **Voice state.** `{micMuted, soundMuted (deafen), webcamEnabled, sharingScreen}` plus speaking
  activity. Activity is server-leased and event-driven (`voice-activity-lease.ts`).
- **App-audio ingest** (desktop). Electron main encodes sidecar PCM to Opus and sends RTP over SRTP
  (`AES_CM_128_HMAC_SHA1_80`, payload type 100) to a mediasoup PlainTransport with comedia. The
  producer then appears as `screen_audio`. If no media arrives within 3 s, the client falls back to
  the renderer worklet and WebRTC (`runtimes/app-audio-ingest.ts`, `desktop/src/main/app-audio-rtp-sender.ts`).
- **IPTV.** It has been removed; only the stub router remains (§2).
- **Signalling flow** (mediasoup-client on web and desktop; Mediasoup-swift on iOS):
  1. `voice.join` or `restoreOrJoin` returns the router RTP capabilities and existing producers.
  2. `createProducerTransport`, then `connectProducerTransport` with DTLS parameters, then
     `produce` for each kind. The server broadcasts `voiceNewProducer`.
  3. `createConsumerTransport`, then `connectConsumerTransport`, then `consume` (paused), then
     `resumeConsumer`. The same sequence runs on every `voiceNewProducer`, and
     `voiceProducerClosed` triggers teardown.
  4. On ICE or DTLS failure the server emits `voiceTransportFailed` and the client calls
     `restartProducerIce` or `restartConsumerIce`. If that is not enough, the client rebuilds its
     transports.
  5. `mutationSeq` orders overlapping voice mutations. A join from another client emits
     `voiceSessionReplaced` to the old session.
- **Reconnect and recovery.**
  - When a socket drops, the server keeps the voice seat for 60 s (`voice-disconnect-grace.ts`,
    with a 5 s fallback).
  - On reconnect, `joinServer` re-binds the pending seat when its incarnation is unchanged, and
    `restoreOrJoin` restores the seat or joins fresh. Restore is transactional, uses an attempt
    registry, and handles supersede, cancel, and conflict cases.
  - After a kick the user is blocked from restoring.
  - The client runs a single voice-session FSM with the phases idle, joining, connected,
    rebuilding, reconnecting and failed.
- **Summaries of `docs/voice/*.md`:**
  - `voice-session-fsm.md`: one hand-written reducer FSM plus a command executor is the single
    source of truth for connection phase, retries and terminal failure. Rebuild and reconnect are
    mutually exclusive.
  - `remote-media-subscription-state.md`: a client-side ledger of remote producers, consume intent,
    consume status and generations for every remote stream kind. Retry, repair and restore are
    derived from it.
  - `session-runtime.md`: `createVoiceSessionRuntime` is a framework-free factory that owns the
    mediasoup Device, init, rejoin, transport rebuild, restore and republish coordination.
  - `provider-composition.md`: `VoiceProvider` only composes focused owners and controllers and
    publishes context. It holds no media logic itself.
  - `video-controllers.md`: webcam and screen-share controllers own acquisition, producer identity,
    republish and cleanup.
  - `share-audio-controller.md`: a framework-free owner of display audio, native RTP ingest and the
    worklet fallback, with startup timeout and teardown.
  - `app-audio-rtp-ingest.md` and `-stage1-validation.md`: the PlainTransport and SRTP ingest
    design (replacing the worklet jitter buffer) and an ffmpeg validation fixture.
  - `recovery-boundary-audit.md`: closed audit of five integration gaps between recovery policy and
    resource controllers. Each gap now has a recovery owner.
  - `websocket-auth-refresh-recovery.md`: **deferred** gap. A rejoin that refreshes auth can lose
    reconnect ownership.
  - `diagnostics.md`: desktop writes `logs/diagnostics.jsonl` to the user-data directory, with
    rotation.
  - `stream-observability.md`: `[stream-event]` JSON records from server and client, joined by
    correlation ids, used to investigate dropped watched streams.

## 7. Desktop (Electron 42 plus Rust sidecar)

- **Renderer.** The desktop app loads the bundled client (`loadFile` or a trusted renderer URL) and
  talks to a configurable server URL stored in `settings-store.ts`. The first run shows the client
  screen `screens/desktop-server-setup`. The app enforces CSP, navigation, window-open and
  permission policies and uses a custom titlebar (`window-controls` IPC). It can pop out media
  windows (`media-popout-windows.ts`). Single-instance lock: per `docs/voice/diagnostics.md`.
- **Screen capture.** Electron `setDisplayMediaRequestHandler` uses a custom source picker
  (`desktop:list-share-sources`), and "system" audio mode supplies `loopback` audio as a fallback
  (`apps/desktop/src/main/index.ts`, `screen-share.ts`).
- **Sidecar** (`apps/desktop/sidecar`, Rust plus a Swift helper). It speaks JSON method calls such
  as `health.ping`, `capabilities.get`, `windows.resolve_source`, `audio_targets.list`,
  `audio_capture.start/stop`, `audio_capture.binary_egress_info` and `push_keybinds.set`. PCM
  leaves the sidecar over a local TCP binary egress.
  - Windows: WASAPI process loopback (include or exclude a process tree), giving per-app and
    system audio. Push-to-talk polls `GetAsyncKeyState`.
  - macOS: ScreenCaptureKit through `macos_app_audio_capture.swift`, giving per-app and system
    audio. Push-to-talk polls `CGEventSourceKeyState`.
  - Linux: PulseAudio or PipeWire probing (`pulse.rs`), giving per-app audio where the backend
    supports it. Global push-to-talk and push-to-mute use the XDG `GlobalShortcuts` portal (zbus)
    or an X11 fallback.
- **Other.**
  - Auto-update uses `electron-updater` with `autoDownload=false`, user-triggered
    (`updater.ts`).
  - `desktop:get-system-idle-seconds` drives auto-away.
  - A before-quit flush leaves voice cleanly.
  - Diagnostics go to JSONL, with Sentry error reporting.
  - **No tray icon** was found: `rg "Tray" apps/desktop/src` returned no matches.

## 8. iOS POC (`apps/ios`)

- **Implemented** (SwiftUI, iOS 17, no WebView): sign-in with 2FA (`AuthClient.swift`), the channel
  list, reading and sending text (`ChatView.swift`), joining voice, mute and deafen, speaker output
  selection, a listen-only mode when `SPEAK` is missing, watching one remote screen share with its
  audio (`ScreenSharePlayer.swift`), APNs voice alerts (`VoiceNotifications.swift`,
  `VoiceAlertSettingsView.swift`) and a diagnostics screen.
- **Protocol.** It hand-implements the tRPC WebSocket protocol (`RPCClient.swift`).
- **Media library.** `VLprojects/mediasoup-client-swift` (the `Mediasoup` package in
  `project.yml`), which wraps libwebrtc.
- **Status.** The README calls it a development POC, not production. It does not upload files,
  publish webcam or screen, or administer the server.

## 9. Secondary subsystems and port judgement

**Plugins** (`apps/server/src/plugins/index.ts`, `packages/shared/src/plugins.ts`). Server-side JS
plugins are loaded from `PLUGINS_PATH`, each with a `package.json` `sharkord.entry`. They receive a
context with a key/value store, logging, event-bus hooks (`message:created/updated/deleted`,
`user:joined`, `voice:runtime_initialized/closed`), voice actions (`getRouter` and `createStream`
for external audio and video over a PlainTransport), slash-style commands with typed arguments, and
typed settings. They are gated by `settings.enablePlugins` and per-plugin `plugin_data.enabled`.
**Judgement: defer.** The JS plugin ABI cannot carry over to Rust. If plugins are needed, design a
new extension model (WASM or an out-of-process webhook or bot API).

**IPTV.** Only inert compatibility stubs remain. **Judgement: drop.** Keep stubs only if old
desktop clients must talk to the Rust server.

**Telemetry, Sentry and OpenTelemetry** (`apps/server/src/telemetry`, `sentry.ts`,
`packages/shared/src/telemetry`, `docs/observability.md`, `docs/server-first-observability.md`).
The server uses an OTel NodeTracerProvider with an OTLP/HTTP exporter, an optional Sentry DSN for
server and client errors, and a client trace and diagnostics relay through the `telemetry.*` tRPC
routes into JSON server logs (VictoriaLogs). The RPC middleware creates a span per call.
`/info` advertises the client Sentry and tracing config. **Judgement:** structured JSON logging,
`/healthz` and basic `tracing` spans are core. Sentry, the client trace relay and the
stream-event diagnostics should be deferred.

**Crons** (`apps/server/src/crons`). A single job runs every 15 minutes and deletes orphaned files.
**Judgement: core**, because storage hygiene matters on a self-hosted box, and it is a single
`tokio` interval.

**Activity log** (`queues/activity-log`, `ActivityLogType`). It records audit events such as user,
role, channel, invite, 2FA and secret-token use. It is **write-only** today: no router reads the
table. The separate `logins` queue stores user agent and geo-IP per login, and `users.getInfo`
shows that data to moderators. **Judgement:** keep the tables and write the events in v1 because
it is cheap and useful later. Defer the geo-IP enrichment and any viewer UI.

**Server settings.** The single `settings` row holds name, description, logo, join password,
registration toggle, storage limits and the plugins toggle. Server self-update
(`others.getUpdate/updateServer`) works only outside Docker. **Judgement:** settings are core;
self-update should be deferred (ship container or package updates instead). Client-side device
settings (mic and webcam devices, push-to-talk and push-to-mute keys with release delay,
echo cancellation, noise suppression, AGC, voice filter, screen resolution, fps, codec preference,
screen audio mode) live in browser storage (`apps/client/src/types.ts` `TDeviceSettings`) and are
not part of the server contract.

## 10. Proposed scope

### Core for v1

1. A single-server model with the same SQLite schema (minus `plugin_data` and IPTV): users, roles,
   `user_roles`, `role_permissions`, categories, channels, the two channel override tables,
   messages, `message_files`, reactions, emojis, read states, invites, refresh tokens, files,
   settings, and `activity_log` (write-only).
2. Auth: `/login` with auto-registration and invites, argon2, the JWT access token plus rotating
   refresh token with reuse detection, `/refresh`, `/logout`, TOTP 2FA with recovery codes, the
   optional server join password, the secret-token ownership claim, and seeding plus rotation for
   user 1.
3. The permission engine exactly as in §3, with owner bypass, private channels and both override
   kinds. This is small and well-specified in `permission-policy.ts`.
4. A realtime gateway over one authenticated WebSocket carrying the join snapshot and the event set
   from §2. The main decision is whether to stay wire-compatible with tRPC (which keeps the current
   web, desktop and iOS clients working) or define a new protocol.
5. Messaging: send, edit, delete, paginated history, the HTML sanitization allowlist, reactions
   with custom emoji, typing, read and unread state, and uploads with temporary-file promotion,
   quotas, Range serving, private-channel attachment tokens, token rotation and the orphan cleanup
   job.
6. Server management: channels and categories (CRUD and reorder), roles, emojis, invites, server
   settings and logo, and moderation (kick, ban, unban, delete, reset password, reset 2FA).
7. Voice: an SFU with per-channel routers, Opus mic audio, mute and deafen, speaking indicators,
   webcam, screen share with screen audio, the transport, produce, consume and resume flow, ICE
   restart, a 60 s seat grace period, `restoreOrJoin`, and session-replaced handling. mediasoup is
   a C++ worker, so the Rust options are `mediasoup` (Rust crate, same worker), `str0m`, or
   `webrtc-rs`. The `mediasoup` crate keeps client compatibility with mediasoup-client and
   Mediasoup-swift.
8. Presence (online, away, idle, offline) and user profiles (name, avatar, banner, bio, banner
   color).
9. Operations: `/healthz`, `/info`, static client serving, JSON logs, CORS and origin checks, and
   per-route rate limits.

### Defer

- Threads: design only, never implemented.
- Expiring attachment links (release N+1). Rotation is enough for v1.
- Link previews: generated but unused by clients. If revived, keep the SSRF guard.
- Plugins, external streams and plugin commands, pending a new extension model.
- IPTV (already removed).
- Native app-audio RTP ingest over PlainTransport and SRTP. v1 can use the WebRTC
  `screen_audio` track path; per-app capture through the desktop sidecar is a desktop concern.
- APNs voice alerts and `voice_alert_devices`. This becomes relevant only if the iOS client ships.
- Server self-update, the Sentry integrations, the client trace and diagnostic relay
  (`telemetry.*`, `voice.reportStreamEvents`), and stream observability.
- Geo-IP login enrichment and an activity-log viewer.
- `voice.reconnectLab` (test-only fault injection).
- Desktop extras: popout windows, auto-update UI, the custom titlebar. Global push-to-talk and
  screen-source picking are worth keeping if a desktop client ships in v1. A tray icon does not
  exist today.
