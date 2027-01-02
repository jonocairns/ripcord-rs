<!-- page: docs/host -->
# Host a server

Run Ripcord on your own machine. One Docker container handles chat, voice and video for your group.

## Before you start

For a fresh server, you’ll need Git, Docker with Buildx and Compose, a hostname you control and a reverse proxy for HTTPS. Install the [desktop app](https://ripcord.here/download) to claim ownership. Already hosting? See [server upgrades](#update-a-ripcord-server) or [migrating from v2.8](#upgrade-from-v28).

> **Joining a friend instead?** [Join a community](https://ripcord.here/docs/join/) with the address and invite your host sent you. You don’t need Docker.

## Build the image

Ripcord doesn’t publish a Docker image yet. Build it on the machine that will run it:

```sh
git clone https://github.com/jonocairns/ripcord-rs.git
cd ripcord-rs
docker buildx build -t ripcord-server --load .
```

Add `--platform linux/amd64` or `--platform linux/arm64` to build for the other kind of machine; that build runs under emulation and takes much longer. The build downloads LiveKit 1.14.0 and checks it against pinned checksums, so the running container never downloads anything.

## Configure Docker Compose

Save this as `compose.yaml` in a separate deployment directory. Replace `203.0.113.10` with the [address members can reach](#set-the-announced-address-or-voice-will-not-connect). Run the remaining commands from that directory.

```yaml
services:
  ripcord:
    image: ripcord-server
    container_name: ripcord
    restart: unless-stopped
    ports:
      # Only the reverse proxy on this host should reach plain HTTP.
      - "127.0.0.1:4991:4991"
      # Voice and video. Both protocols, same number inside and out.
      - "40000:40000/udp"
      - "40000:40000/tcp"
    environment:
      RIPCORD_DATA_DIR: /data
      # The public address clients reach this host on (an IP or a hostname).
      RIPCORD_RTC_IP: "203.0.113.10"
      # Your reverse proxy, so rate limits see real client addresses.
      # RIPCORD_TRUSTED_PROXIES: "172.18.0.0/16"
    volumes:
      - ripcord_data:/data

volumes:
  ripcord_data:
```

## Open the ports

| Port | What uses it |
| --- | --- |
| 443/TCP | HTTPS proxy for sign-in, chat, uploads and voice signalling |
| 40000/UDP | Voice and video |
| 40000/TCP | Voice and video for networks that block UDP |

For a public server behind a router, forward these ports and allow them in your firewall. For LAN-only hosting, restrict them to the LAN without port forwarding. The media port is not HTTP and never goes through the reverse proxy.

To use another media port, set `RIPCORD_RTC_PORT` and publish the same number on both sides, such as `-p 41000:41000/udp -p 41000:41000/tcp` with `RIPCORD_RTC_PORT=41000`. LiveKit tells clients its own port number, so a mapping from one number to another breaks voice.

## Set up HTTPS

Point your hostname at the server. For Caddy on the same host, replace `chat.example.com` in this Caddyfile with your hostname and reload Caddy. It handles certificates and WebSockets. For LAN hosting or nginx, follow the [TLS instructions](#put-a-reverse-proxy-with-tls-in-front). Keep port 4991 private.

```text
chat.example.com {
    reverse_proxy 127.0.0.1:4991
}
```

## Start and check

```sh
docker compose up -d
docker logs --since 15m ripcord
```

If the logs warn that `RIPCORD_RTC_IP` is missing, fix the Compose file. [Set the trusted proxy](#tell-ripcord-which-proxy-to-trust) so members don’t share one sign-in limit. Run `docker compose up -d` again to apply changes.

From another device, open `https://chat.example.com/healthz` with your hostname. Look for `"status":"ok"` and `"db":true`. This checks the server and database. You’ll test calls separately. Fix certificate errors before signing in.

## Set up the first Owner

New servers require an invite. In the desktop app, enter your server’s trusted HTTPS address, choose **Continue** and check the server name and address. Only then run this in a private terminal on the host:

```sh
docker exec ripcord ripcord-server owner-code
```

For a native install, run `ripcord-server owner-code` with the same `RIPCORD_DATA_DIR` as the server. Only this command prints the code. It works **once, for ten minutes**. Issuing another immediately invalidates the previous one. Anyone with the code can create an Owner, even without the server password. Protect host and database access, including backups. Don't paste codes into chat, logs or tickets.

Owner codes work only in the desktop app's **Create account** form. The iOS invite field accepts ordinary invitations. On desktop, check the server's HTTPS address, choose a new username and password and paste the entire code into the invite or Owner code field. Leave the shared server password blank. The code cannot sign in to or promote an existing account.

Check the suggested **Public display name** before submitting the form. Other members will see it when you join.

Keep registration invite-only. In the desktop app, select **Settings → Access → Who can join → Invite only**.

[Invite one member](#invite-a-member) to test on another device, then [back up the volume](#encrypt-a-stopped-snapshot).

<!-- page: docs/access -->
# Invites and permissions

An invite lets someone make an account. Roles and channel permissions control what that account can do.

## Invite a member

1. Open **Settings → Invites**. Choose **Create invite**, then **Create and copy**. The default code works once within seven days. A maximum of 0 allows unlimited uses until expiry. **Revoke** stops further use without removing existing members.
2. Send the person the final HTTPS address, their code and a way to reach you if they can’t sign in. Send any shared server password separately. Never share an Owner code.
3. Ask them to [join on a second device](https://ripcord.here/docs/join/). If the invite has expired or been used, create a new one. [Keep registration invite-only](#set-up-the-first-owner). Open registration lets anyone with the address and any required server password register.

## Grant private channel access

Open **Settings → Channels**, select a channel and open **Access**. Turn on **Private channel** before sharing anything sensitive. Making a channel public exposes its history to everyone on the server, even if it has overrides.

> **Check the person before granting access.** If two names match, confirm privately which account to add. If you still use Windows 0.3.0, [upgrade first](https://ripcord.here/download/). That version lists only display names and grants all channel permissions, including access to history, as soon as you select someone.

Under **Permission overrides**, choose **Add override**, select a role or person and review the permissions before saving. For read-only access, keep only **View channel**. Choose **Add override** to save.

Owners can see every private channel. Otherwise a person’s override replaces their role overrides for that channel. Without one, any of their roles can grant access. Server-wide permissions still apply. Manage those under **Settings → Roles**, then assign roles under **Manage member**.

Test with a non-Owner account. Check that the channel stays hidden before the grant, then read a message and exchange a test attachment. Join a voice channel together from different networks. If chat works but calls fail, check the [media address](#set-the-announced-address-or-voice-will-not-connect) and [ports](#open-the-ports).

## What the operator can read

The person who runs the server can read messages, including direct messages, and open uploaded files. Private channels limit other members’ access. HTTPS protects the connection to the server, and WebRTC encrypts calls between members and LiveKit. Ripcord does not provide end-to-end encryption. Protect the database, logs and backups, and tell members how long you keep them.

<!-- page: docs/recovery -->
# Account recovery

## Recover a member’s account

Try **Use a recovery code** at the two-factor prompt if your authenticator is unavailable. Each code works once. If you’re locked out, contact an Owner outside Ripcord. Don’t send anyone your password or codes.

Owners should verify the member’s identity first, then use **Manage member → Account access**. Reset only the lost factor. Share temporary passwords privately. If the member lost the authenticator and all recovery codes, use **Reset 2FA** and ask them to set up two-factor authentication again.

## Recover a locked-out sole Owner

1. Verify the Owner's identity outside Ripcord. [Issue a new Owner code](#set-up-the-first-owner) and create a temporary Owner under a different username. Give it a distinct display name under **My account**. Keep registration closed.
2. If the shared server password is lost, change it under **Settings → Access → Server password**. On the original account, choose **Manage member → Account access → Reset password**. Confirm with the temporary Owner’s own password and, if enabled, an authenticator or recovery code. Use **Reset 2FA** separately only if the original Owner also lost their authenticator and recovery codes.
3. Sign in as the original Owner with the temporary password and set a new password when prompted. Check that the account still has its history and Owner access. From that account, select the temporary Owner and choose **Manage member → Account access → Delete user**. A used code expires immediately, but the account it created stays an Owner until removed. Send new invites from the restored account.

## Lost devices

Use **Sign out everywhere** from a device you control to end all sessions and calls on this server, including the current one. On desktop, find it under **My account → Security**. Change your password if someone may know it. Ordinary **Sign out** only clears the current device and revokes its refresh session when online. If you cannot sign in, contact an Owner outside Ripcord. After a reset, check the Owner’s display name, member ID and time in the notice. Report any reset you did not request.

## Abuse reports and account removal

Give members a way to reach the Owner outside Ripcord, such as an email address included with every invitation. Keep it available after lockout. For abuse reports, ask for the server, channel, time and account involved. For deletion, verify the requester's identity before using **Manage member → Account access → Delete user**. Never ask for passwords or recovery codes.

Signing out leaves the account and history intact. Deleting a user disconnects them, invalidates their access and frees the username. It removes their channel and group messages, including posts in groups they left. Other people's channel and group posts remain. One-to-one conversations with the deleted account disappear for both participants.

Deletion also removes the member's reactions, custom emoji they uploaded and invitations they created. It does not recall downloads, screenshots or backups. Explain these effects and your backup retention policy before deleting an account.

<!-- page: docs/network -->
# Media and HTTPS

## Set the announced address, or voice will not connect

`RIPCORD_RTC_IP` is the address clients send media to. v2.8 looked up its public IP by itself at start; Ripcord does not. Without the setting it announces the container's own address, which no other machine can reach, and logs a warning that `RIPCORD_RTC_IP is not set`. So always set it:

- On a public server, use its public IP.
- At home behind a router, use your public IP and forward port 40000 (UDP and TCP) to the host.
- For a LAN-only server, use the host's LAN IP.

A hostname works too, which suits a dynamic DNS name. Ripcord looks it up once at start, so restart the container after the address changes. Check DNS from the host and test a call from a member’s network.

## Put a reverse proxy with TLS in front

Desktop and iOS require trusted HTTPS, including on a LAN. Give members the final origin, such as `https://chat.example.com` (a bare hostname also uses HTTPS). Serve it at the root, without redirects. The proxy must pass WebSocket upgrades on `/ws` (chat) and `/rtc` and its subpaths (voice signalling). Allow request bodies larger than the file size limit (2 GiB by default) to leave room for multipart headers. Explain [what the operator can read](#what-the-operator-can-read) to your members.

Use a publicly trusted certificate with the right hostname and full chain. For private service, use DNS validation for a domain you control, private DNS pointing to the LAN IP, and firewall both the HTTPS and media ports to your group. Do not open inbound ports to the internet for LAN hosting. A locally installed root alone may work for login but fail for chat, which uses bundled roots. Keep the unencrypted upstream on loopback or an isolated container network. Never expose port 4991 to members.

Before cutover and after renewal, test `/healthz`, sign-in, a chat message, file upload and download, a call and reconnect on desktop and iOS. If trust fails, fix the chain, DNS or expiry and retry with the saved session. Old HTTP sessions require a new sign-in at the confirmed HTTPS address. Ripcord never sends their saved tokens to a replacement address.

Forward `X-Token` and `Range` to Ripcord without logging their values. Never cache all of `/public` at the proxy: it serves both public assets and private attachments. Honour `Cache-Control: no-store`. Each new attachment request checks current access. Removing a member stops future requests, including seeks that need more data. It cannot recall a download already in progress or a local copy.

[Caddy](#set-up-https) handles `X-Forwarded-For` by itself. With nginx, set the upgrade headers yourself. Disable request logging or redact query strings: voice URLs can contain credentials.

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}

server {
    listen 443 ssl;
    server_name chat.example.com;
    ssl_certificate     /etc/letsencrypt/live/chat.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/chat.example.com/privkey.pem;
    access_log off;
    client_max_body_size 2049m;

    location / {
        proxy_pass http://127.0.0.1:4991;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_read_timeout 1h;
        proxy_request_buffering off;
    }
}
```

## Tell Ripcord which proxy to trust

Behind a proxy, every request reaches Ripcord from the proxy's address. Ripcord limits sign-in attempts per address (5 a minute), so without this setting all your users share one budget, and a few typos lock everyone out for a minute.

Set `RIPCORD_TRUSTED_PROXIES` to the proxy's address as Ripcord sees it: a comma-separated list of addresses or ranges.

- A proxy on the host arrives from the gateway of the container's network. Under Compose that network is `<project>_default`, where the project is the directory name unless you set one:

  ```sh
  docker network inspect <project>_default -f '{{range .IPAM.Config}}{{.Gateway}}{{end}}'
  ```

  With plain `docker run` it is the default bridge's gateway, usually `172.17.0.1` (`docker network inspect bridge` with the same `-f`).
- A proxy container on the same Compose network arrives from its own address on that network. Trust the network's subnet, from the same command with `{{.Subnet}}` in place of `{{.Gateway}}`.

Compose can give the network a new subnet when it recreates it after `docker compose down`, so check the address again then, or fix the subnet under `networks:` in the Compose file.

Ripcord then takes the client address from `X-Forwarded-For`, reading it from the right and skipping trusted hops, so a client cannot claim another address by adding its own entries. Requests from any other address are counted against that address, and their `X-Forwarded-For` is ignored. Do not trust a range that clients can connect from directly: on Docker Desktop (macOS and Windows) every published-port connection arrives from the same gateway, so publish 4991 on 127.0.0.1 there.

<!-- page: docs/backups -->
# Backups and restores

## Keep the data volume and back it up

The [Compose example](#configure-docker-compose) mounts the data volume at `/data` and sets `RIPCORD_DATA_DIR` to match. **On existing servers, keep the original mount and settings.** Check the container paths with `docker inspect --format '{{range .Mounts}}{{println .Destination}}{{end}}' ripcord` and use the data volume’s destination for `data_dir` below.

Back up the entire volume: the database (`db.sqlite` with its `-wal` and `-shm` files), uploaded files (`uploads/` and `public/`), and unfinished uploads (`tmp/`). A volume from v2.8 also holds `mediasoup/`, `interface/`, `drizzle/`, `logs/` and `plugins/`; Ripcord ignores them, and v2.8 needs them if you roll back.

## Encrypt a stopped snapshot

Use Bash, Docker Compose and [age](https://age-encryption.org/). On a trusted recovery machine, run `age-keygen -o ripcord.key` once. Keep the private key offline, separate from the backups, with a second secure copy. Put only its public recipient (`age-keygen -y ripcord.key`) in `ripcord.recipient` beside the Compose file. Losing the private key loses the backups.

From the Compose directory with Ripcord running, stop writes briefly and stream the entire volume into an encrypted file outside the volume. Keep the original container until the backup finishes. The subshell restarts it even if the pipeline fails.

```bash
(
  set -euo pipefail
  umask 077
  archive="ripcord-$(date -u +%Y%m%dT%H%M%SZ).tar.gz.age"
  data_dir=/data  # Use the existing container's data mount destination.
  source_id=$(docker compose ps -q ripcord)
  test -n "$source_id"
  docker compose stop ripcord
  trap 'docker compose start ripcord || exit 1' EXIT
  docker run --rm --network none --volumes-from "$source_id:ro" debian:trixie-slim \
    sh -c 'cd "$1" && test -s db.sqlite && tar czf - .' sh "$data_dir" \
    | age -R ripcord.recipient -o "$archive.partial"
  mv "$archive.partial" "$archive"
  echo "$archive"
)
```

Keep dated copies off-host with restricted access and a retention limit. Back up the Compose file, proxy configuration and deployment secrets separately under encryption. Check `/healthz` after restart. Test restores regularly on an isolated machine without push credentials.

## Restore and invalidate sessions

These steps apply to Ripcord server versions 0.3.0 through 0.5.0. Restore with the same version that made the backup before trying an upgrade.

**Keep the restored server isolated. Do not create accounts, even temporary Owners, until more than 24 hours after the old server last ran.** A restore can reuse the ID of an account created after the snapshot. That account’s access token could then open the new account until it expires. Check both clocks and leave registration closed. For a drill while the original is running, use existing test accounts only.

Use a trusted archive, the matching server version and an **empty, new volume**. Never unpack over the working database. On the recovery machine set `archive` to the encrypted file's path and make `ripcord.key` available securely. Stop if any command fails. Discard a failed restore volume, even if it looks complete.

```bash
(
  set -euo pipefail
  volume="ripcord-restore-$(date -u +%Y%m%dT%H%M%SZ)-$RANDOM"
  if docker volume inspect "$volume" >/dev/null 2>&1; then exit 1; fi
  docker volume create "$volume" >/dev/null
  echo "Recovery volume: $volume"
  age -d -i ripcord.key "$archive" | docker run --rm -i --network none \
    -v "$volume:/data" debian:trixie-slim tar xzf - -C /data
  docker run --rm -i --network none -v "$volume:/data" python:3.13-slim python - <<'PY'
import secrets, sqlite3
db = sqlite3.connect('file:/data/db.sqlite?mode=rw', uri=True)
db.execute('PRAGMA foreign_keys = ON')
if db.execute('PRAGMA integrity_check').fetchall() != [('ok',)] or db.execute('PRAGMA foreign_key_check').fetchone():
    raise SystemExit('Database check failed')
with db:
    db.execute('UPDATE users SET token_version = ?', (secrets.randbits(61) + 2**61,))
    db.execute('DELETE FROM voice_alert_devices')
    db.execute('DELETE FROM refresh_tokens')
    db.execute('DELETE FROM owner_setup')
    db.execute('DELETE FROM invites')
    db.execute('UPDATE settings SET allow_new_users = 0')
db.close()
PY
  echo "Ready for isolated checks: $volume"
)
```

Each restore gives existing accounts a fresh session version, clears refresh sessions, push registrations, Owner codes and invites, and closes registration. **Keep `settings.auth_token_secret` intact**: it also protects authenticator secrets.

Review changes since the snapshot with the Owner before allowing members back in. Restoring can undo 2FA enrolment, reactivate a lost authenticator or spent recovery codes, and bring back old passwords, deleted accounts and permissions. Reapply removals, bans and resets. Restrict access to affected accounts until their owners have secured them again.

In a separate Compose project, replace the top-level `volumes` block with the following, substituting the printed volume name. Keep the service mount unchanged. Use a unique container name, loopback-only ports and no public proxy for the drill.

```yaml
volumes:
  ripcord_data:
    external: true
    name: RECOVERY_VOLUME_NAME
```

Start with `docker compose up -d`. Check `/healthz`, refusal of a saved session, fresh sign-in including 2FA, message history and an attachment. For a real cutover, stop the old server and keep its volume offline. Restore HTTPS routing only after the checks and the 24-hour wait. Have everyone sign in again and issue fresh invites as needed. Never bring an old snapshot back online without repeating session invalidation.

<!-- page: docs/upgrades -->
# Server upgrades

## Update a Ripcord server

1. Read the [release notes](https://github.com/jonocairns/ripcord-rs/releases). Record your current revision, image and configuration. Take an [encrypted backup](#encrypt-a-stopped-snapshot) and test a restore in isolation. Rehearse changes to an existing community on a copy only.
2. Check out the chosen release tag and [build the image](#build-the-image) with a new tag, for example `docker buildx build -t ripcord-server:0.5.0 --load .` from a `v0.5.0` checkout. Keep the old image.
3. In the original Compose directory, change `image:` to the new tag. Keep the same project name and volume. Run `docker compose up -d`. Never run `docker compose down -v` to upgrade: that removes the data volume.
4. Check [server health](#start-and-check), sign-in with two-factor authentication, settings, message history, a private attachment and a call from a second device. Check a saved session and a fresh sign-in. Confirm registration still requires invites if it did before.

If a check fails, stop the new server and keep the volume for investigation. Don’t assume an older image understands a newer database. Use the matching backup and [restore procedure](#keep-the-data-volume-and-back-it-up) if necessary. Writes since the snapshot won’t be in the restored database.

## Upgrade from v2.8

Ripcord preserves existing accounts, registration settings and invites. Old ownership tokens no longer work. Users need the new Ripcord desktop app: the v2.8 apps and the browser client cannot connect to this server.

1. Stop v2.8 and keep its container. Follow [the encrypted backup steps](#encrypt-a-stopped-snapshot), using `source_id=ripcord` for the stopped v2.8 container instead of the `docker compose ps` lookup. Omit the `stop` and `trap` lines so it stays stopped. Verify the archive before continuing.
2. **Set `RIPCORD_RTC_IP` before you swap the image, or voice breaks.** v2.8 found its public IP by itself, and its Compose file set no address; Ripcord does not look it up, and without the setting announces the container's private address. See [Set the announced address](#set-the-announced-address-or-voice-will-not-connect).
3. Check your other settings. Use `RIPCORD_PORT` for HTTP and `RIPCORD_RTC_PORT` for media. Ripcord still accepts the v2.8 port and announced address variables and `port` under `[server]` in `config.ini`. It ignores `[webRtc]`, so move any media settings from there into the environment. Unlike v2.8’s private-range proxy setting, Ripcord trusts only what `RIPCORD_TRUSTED_PROXIES` lists. `RIPCORD_CLIENT_IP_HEADER` is not supported.
4. Change `image:` to `ripcord-server` and add `RIPCORD_RTC_IP` and `RIPCORD_TRUSTED_PROXIES` under `environment:`. Keep the volume and media ports. Restrict the HTTP port to the [HTTPS proxy](#put-a-reverse-proxy-with-tls-in-front), then run `docker compose up -d`. Check that `docker logs ripcord` shows no `RIPCORD_RTC_IP is not set` warning.
5. If user 1 still had the old default password, startup replaces it, discards the replacement and revokes its sessions. Use [Owner recovery](#recover-a-locked-out-sole-owner) if you used that account. [Check who can join](#set-up-the-first-owner): previously open servers stay open until you close registration.

### Roll back by starting v2.8 on the same volume

Stop Ripcord, set `image:` back to your v2.8 tag, and start it. Everything written since the upgrade stays: Ripcord only adds to the schema. **Messages the new server wrote show as raw Markdown text in v2.8**, such as `**bold**` with its asterisks, because v2.8 expects HTML. The v0.3.0 session invalidation commands require tables missing from an original v2.8 backup. Use the matching version’s recovery procedure for that archive.

<!-- page: docs/notifications -->
# Mobile notifications

**Push is off by default.** You can enable Android, iOS or both. Only configure push if you control the server and build the corresponding app. Never distribute provider credentials to other server operators.

## Optional Android notifications

1. Register the Android application ID (`nz.ripcord` by default) in Firebase and enable the Firebase Cloud Messaging (FCM) HTTP v1 API. Put the **client** `google-services.json` in `android/app/`. From `android/`, run `./build-native.sh --release` to generate the Rust library and Kotlin bindings, then `./gradlew -PenableFcm=true :app:assembleDebug`. A default build needs no Firebase configuration.
2. Give a dedicated service account permission to send FCM messages in the same project. Mount its **private service account JSON** read-only outside the data volume. Set `RIPCORD_FCM_KEY_PATH` to the file path **inside the container**. Never put this key in the app, image, repository or logs.
3. Allow outbound HTTPS to `oauth2.googleapis.com` and `fcm.googleapis.com` on port 443. Restart the server after changing the file or setting. Remove the setting and restart to disable Android delivery without affecting Apple devices.
4. On a device with Google Play services, open **Settings → Notifications**, enable alerts and grant notification permission. Test with a direct message from another account while the app is in the background. Tap the alert and check that it opens the right conversation.

Google receives the delivery token, alert type, server, recipient and channel IDs and, for message alerts, the message ID. Ripcord sends no names or message content to FCM. Alerts can wait up to one minute for voice or 24 hours for messages. Signing out cannot recall a queued alert.

## Optional iOS notifications

Use Apple Push Notification service (APNs) credentials for the app you build.

1. Use a device build with Push Notifications in the app's provisioning profile. Match the app's bundle ID and `aps-environment` to the server settings below.
2. Mount the APNs `.p8` signing key read-only outside the data volume. Set `RIPCORD_APNS_KEY_PATH` to the path **inside the container**, and set `RIPCORD_APNS_TEAM_ID` and `RIPCORD_APNS_KEY_ID`. Keep the key out of the image, repository and logs.
3. Set `RIPCORD_APNS_SANDBOX=1` for the development entitlement. Otherwise the server uses production APNs. `RIPCORD_APNS_TOPIC` defaults to `nz.ripcord.Ripcord`; override it for a different bundle ID. Allow outbound HTTPS with HTTP/2 to `api.sandbox.push.apple.com` or `api.push.apple.com` on port 443. Restart the server after changing the settings or key. Remove the three required settings and restart to disable delivery.

## Choose alerts on a device

On each iPhone, open **You → Notifications → Enable notifications** and allow notifications. Choices are per account and device. Signing out or disabling notifications in iOS Settings keeps your choices. Turning them off in Ripcord clears the choices for that device.

- New subscriptions start with direct messages (including group DMs) and direct @mentions. Choose **All messages**, **Mentions only** or **Off** for text channels, then override individual channels. Tapping a message alert opens the conversation. Ripcord suppresses the banner when you're already viewing it.
- Voice channels are opt-in. Only a manual join to an empty channel starts an alert, at most once a minute per channel. Tapping opens the channel without joining. Existing voice subscribers keep their selections and do not automatically start receiving message alerts.

Delivery is best effort. The server checks current access and session before sending. Apple can queue a message alert for up to 24 hours and a voice alert for up to one minute. Signing out does not recall alerts already sent to Apple.

Apple receives the device token, server, recipient and channel IDs, alert text and, for message alerts, the message ID. Message alerts omit sender names, channel names and message content. Public voice alerts name the caller and channel. Private voice alerts say “Someone started a voice chat.”
