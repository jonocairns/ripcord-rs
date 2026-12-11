# Self-hosting Ripcord

Ripcord runs as one Docker container that holds the chat server and its voice and video server (LiveKit). Give it a data volume, open one web port and one media port, tell it the address clients reach it on, and put it behind a reverse proxy for HTTPS. An existing v2.8 install upgrades by swapping the image on the same volume and setting its public address, and rolls back the same way.

This guide covers running the image, the ports, the announced media address, a reverse proxy with TLS, backups, claiming ownership, and upgrading from v2.8. The last section is for maintainers who update the bundled LiveKit.

## Build the image

Releases do not publish this image yet, so build it from a checkout of the repository. Docker builds for the machine it runs on:

```sh
docker buildx build -t ripcord-server --load -f rust/Dockerfile rust
```

Add `--platform linux/amd64` or `--platform linux/arm64` to build for the other kind of machine; that build runs under emulation and takes much longer. The build downloads LiveKit 1.14.0 and checks it against pinned checksums, so the running container never downloads anything.

## Run it with Docker Compose

```yaml
services:
  ripcord:
    image: ripcord-server
    container_name: ripcord
    restart: unless-stopped
    ports:
      # Web and WebSocket. Behind a reverse proxy on this host, publish it
      # on loopback only: "127.0.0.1:4991:4991".
      - "4991:4991"
      # Voice and video. Both protocols, same number inside and out.
      - "40000:40000/udp"
      - "40000:40000/tcp"
    environment:
      # The public address clients reach this host on (an IP or a hostname).
      RIPCORD_RTC_IP: "203.0.113.10"
      # Your reverse proxy, so rate limits see real client addresses.
      # RIPCORD_TRUSTED_PROXIES: "172.18.0.0/16"
    volumes:
      - ripcord_data:/root/.config/sharkord

volumes:
  ripcord_data:
```

Start it with `docker compose up -d`. Logs are JSON lines in `docker logs ripcord`.

## Open two ports to the internet

| Port | Protocol | What uses it |
| --- | --- | --- |
| 443 (your proxy) or 4991 | TCP | The apps: sign-in, chat, uploads, and voice signalling |
| 40000 | UDP | Voice and video |
| 40000 | TCP | Voice and video for networks that block UDP |

Forward these on your router and allow them in your firewall. Nothing else listens outside the container. The media port is not HTTP and never goes through the reverse proxy.

To use another media port, set `RIPCORD_RTC_PORT` and publish the same number on both sides, such as `-p 41000:41000/udp -p 41000:41000/tcp` with `RIPCORD_RTC_PORT=41000`. LiveKit tells clients its own port number, so a mapping from one number to another breaks voice.

## Set the announced address, or voice will not connect

`RIPCORD_RTC_IP` is the address clients send media to. v2.8 looked up its public IP by itself at start; Ripcord does not. Without the setting it announces the container's own address, which no other machine can reach, and logs a warning that `RIPCORD_RTC_IP is not set`. So always set it:

- On a public server, use its public IP.
- At home behind a router, use your public IP and forward port 40000 (UDP and TCP) to the host.
- For a LAN-only server, use the host's LAN IP.

A hostname works too, which suits a dynamic DNS name. Ripcord looks it up once at start, so restart the container after the address changes. The server logs the address it uses on the `starting livekit-server` line.

## Put a reverse proxy with TLS in front

The proxy serves HTTPS and passes WebSocket upgrades on `/ws` (chat) and `/rtc` (voice signalling). Clients then connect to `https://chat.example.com`. Allow large request bodies: uploads go up to the server's file size limit, 2 GB by default.

Caddy gets a certificate and handles WebSockets and `X-Forwarded-For` by itself:

```text
chat.example.com {
    reverse_proxy 127.0.0.1:4991
}
```

With nginx, set the upgrade headers yourself:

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
    client_max_body_size 2g;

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

## Keep the data volume and back it up

Everything Ripcord keeps is in the volume at `/root/.config/sharkord`: the database (`db.sqlite` with its `-wal` and `-shm` files), uploaded files (`uploads/` and `public/`), and unfinished uploads (`tmp/`). A volume from v2.8 also holds `mediasoup/`, `interface/`, `drizzle/`, `logs/` and `plugins/`; Ripcord ignores them, and v2.8 needs them if you roll back.

Back up with the container stopped, so the database files are consistent. These commands reach the data through the `ripcord` container, so they work whether it is a named volume (Compose calls it `<project>_ripcord_data`) or a directory such as v2.8's `./data`:

```sh
docker compose stop ripcord
docker run --rm --volumes-from ripcord -v "$PWD":/backup debian:trixie-slim \
  tar czf /backup/ripcord-$(date +%F).tar.gz -C /root/.config/sharkord .
docker compose start ripcord
```

Check that the archive is not empty with `tar tzf ripcord-<date>.tar.gz | head`. To restore one, empty the data and unpack it the same way:

```sh
docker compose stop ripcord
docker run --rm --volumes-from ripcord -v "$PWD":/backup debian:trixie-slim sh -c \
  'find /root/.config/sharkord -mindepth 1 -delete &&
   tar xzf /backup/ripcord-2026-12-11.tar.gz -C /root/.config/sharkord'
docker compose start ripcord
```

## Claim ownership with the secret token

On its first start with an empty volume, Ripcord prints a secret token once:

```sh
docker logs ripcord 2>/dev/null | grep "Secret token"
```

Save it somewhere private: anyone with it can become an Owner. In the Ripcord desktop app, add the server, sign in with your own account (a new name creates an account while registration is open), and open **Server settings**. Paste the token under **Claim ownership** and choose **Claim**. The token works again later, so keep it for recovery. If you lose it, another Owner can give your account the Owner role.

## Upgrade from v2.8

Ripcord opens the v2.8 database as it is, keeps its schema, and accepts every existing password. Users need the new Ripcord desktop app: the v2.8 apps and the browser client cannot connect to this server.

1. Back up the data as above, with v2.8 stopped. v2.8's Compose file also named its container `ripcord`, so the same commands work.
2. **Set `RIPCORD_RTC_IP` before you swap the image, or voice breaks.** v2.8 found its public IP by itself, and its Compose file set no address; Ripcord does not look it up, and without the setting announces the container's private address. See [Set the announced address](#set-the-announced-address-or-voice-will-not-connect).
3. Check your other settings. Ripcord reads `SHARKORD_PORT`, `SHARKORD_WEBRTC_PORT`, `SHARKORD_WEBRTC_IPV4_ANNOUNCED_ADDRESS` (and the older `SHARKORD_WEBRTC_ANNOUNCED_ADDRESS`), and `port` under `[server]` in `config.ini`. It does not read the `[webRtc]` section of `config.ini`, so move a media port or address set there into the environment. v2.8 trusted any private-range proxy by default when `SHARKORD_TRUST_PROXY` was on; Ripcord trusts only what `RIPCORD_TRUSTED_PROXIES` lists. `RIPCORD_CLIENT_IP_HEADER` is not supported.
4. Change `image:` to `ripcord-server`, add `RIPCORD_RTC_IP` (and `RIPCORD_TRUSTED_PROXIES` behind a proxy) under `environment:`, and run `docker compose up -d`. Keep the `ports:` and `volumes:` lines as they are. Check that `docker logs ripcord` shows no `RIPCORD_RTC_IP is not set` warning.
5. If the built-in account (user 1) still had the old default password, the first start replaces it and prints the new one once, as v2.8 did. Find it with `docker logs ripcord 2>/dev/null | grep "New password"`.

### Roll back by starting v2.8 on the same volume

Stop Ripcord, set `image:` back to your v2.8 tag, and start it. Everything written since the upgrade stays: Ripcord only adds to the schema. **Messages the new server wrote show as raw Markdown text in v2.8**, such as `**bold**` with its asterisks, because v2.8 expects HTML. Restoring the backup instead gives the exact old state but loses everything since the upgrade.

## For maintainers: check LiveKit's pion fork before re-pinning

LiveKit 1.14.0 ships a pion fork that keeps every unpublished simulcast layer's buffer until the publisher leaves, so Ripcord publishes video without simulcast (see `rust/spikes/livekit/RESULTS.md`). Before pinning a newer LiveKit, read the `replace` line in its `go.mod`:

```sh
curl -s https://raw.githubusercontent.com/livekit/livekit/v1.15.0/go.mod | grep webrtc-pion
```

1.14.0 has `github.com/livekit/webrtc-pion/v4 v4.2.25-warp.5`. Version `v4.2.29-warp.1` or later carries pion's fix (pion/webrtc#3707, "Release stopped streams for undeclared SSRCs"). Only with that fix is it worth revisiting simulcast, and then confirm it with `crates/e2e/examples/churn.rs`, comparing its simulcast phase with its single-layer phase.

To re-pin, take the archive hashes from the release's `checksums.txt`, extract `livekit-server` and hash it, and update `VERSION` and `PINS` in `crates/server/src/voice/livekit.rs` along with the URL and hashes in `rust/Dockerfile`. A unit test fails while the two disagree. Then run `rust/scripts/check.sh`, `rust/scripts/e2e.sh --docker`, and the memory runs in [memory.md](memory.md).
