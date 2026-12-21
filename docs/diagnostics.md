# Ripcord diagnostics

Look for the operation and code in the server’s JSON output. For example, `/login` with `401` means the credentials were rejected. `429` means a rate limit applied. The server keeps client addresses in memory for connections and rate limits. It reports ports without addresses and reports LiveKit readiness, exits and restarts without forwarding LiveKit’s raw output.

For a server error, check nearby `ERROR` entries. `setting` names the setting to check without showing its value. `AddrInUse` means another listener holds the port. For `PermissionDenied`, check the server account’s permissions. SQLite code `5` means the database is busy, `13` means storage is full and `19` means a constraint failed. For an extended SQLite code, the low byte gives the primary code.

## When calls fail

1. Look for `livekit-server ready`. If the child repeatedly exits before readiness, check that `RIPCORD_LIVEKIT_BIN` is executable and that no other service occupies `RIPCORD_RTC_PORT` on TCP or UDP.
2. If joining fails, check that the HTTPS proxy passes WebSocket upgrades for `/rtc`. If people join but hear nothing, check `RIPCORD_RTC_IP` from the affected network. Forward the **same** media port on TCP and UDP through the firewall, router and container, outside the HTTP proxy. Restart after changing the announced address or its DNS record.
3. Reproduce with two disposable accounts. For video, set `RUST_LOG=info,ripcord_desktop::stats=debug` on both desktops. Compare sender `source`, `encoded` and `sent` rates with receiver `fps`, `lost` and `freezes`. Healthy sending with rising receiver loss points to the network.

Readiness alone cannot confirm media delivery. LiveKit’s raw logs can expose peer addresses and credentials. If deeper inspection is necessary, use a separate isolated test instance with synthetic media and fresh test credentials. Never copy the running server’s `LIVEKIT_CONFIG`, publish raw logs or expose the debug port.

## Retention

Ripcord checks SQLite at startup and once a minute while running. It removes ordinary activity records at 7 days and security events, including account, access and moderation changes, at 30 days. It writes no new login records and applies the 30-day cutoff to legacy logins. Older installations can still have historical addresses or private details until those records expire. These limits do not delete messages or files.

Operators control reverse proxy logs, container output, system logs and backups. Ripcord cannot expire those copies. Disable request logging or omit addresses, URLs, headers and bodies. Restrict access, set short retention for captured output and expire encrypted backups separately. Never redirect the output of `ripcord-server owner-code` to a log.
