# Ripcord diagnostics

Look for the operation and code in the server’s JSON output. For example, `/login` with `401` means the credentials were rejected. `429` means a rate limit applied. The server keeps client addresses in memory for connections and rate limits. It reports ports without addresses and reports LiveKit readiness, exits and restarts without forwarding LiveKit’s raw output.

For a server error, check nearby `ERROR` entries. `setting` names the setting to check without showing its value. `AddrInUse` means another listener holds the port. For `PermissionDenied`, check the server account’s permissions. SQLite code `5` means the database is busy, `13` means storage is full and `19` means a constraint failed. For an extended SQLite code, the low byte gives the primary code.

## Client and server events in Docker logs

Run `docker logs --since 15m ripcord 2>&1` to see both sources at default settings. The API writes JSON lines to stderr. Check `level` for severity. Search `fields` by `username`, `channel_id` and time, then follow one `trace_id` across `source=client` and `source=server`. Each action has a new OpenTelemetry trace. `span_id` and `parent_span_id` link its steps.

For example, with `jq` installed, find recent joins for an account and channel:

```sh
docker logs --since 15m ripcord 2>&1 | jq -c '.fields | select(.operation == "voice.join" and .username == "iris" and .channel_id == 2) | {trace_id,source,stage,reason,duration_ms,elapsed_ms,retries,outcome}'
```

The API may receive a batch after the server response. Compare `duration_ms` (time since the previous step) and `elapsed_ms` (total so far) within each source. The API estimates `event_ms` from `received_ms` and time in the device queue, so a wrong device clock cannot invalidate a batch. This estimate excludes transit time. A successful step only confirms that step.

| Last evidence on a join | What to check |
| --- | --- |
| `permission` failed with `forbidden` | Check channel and role permissions. The server refused admission. |
| `subscribe` succeeded, then `first_audio` failed with `no_audio` | Check the media path. An unmuted microphone was expected, but fresh packets and decoded samples did not both arrive. |
| `playback` reports `muted` with outcome `suppressed` | Check deafen, master volume and the individual voice or stream control. Intentional silence pauses the playback deadline. |
| `first_audio` succeeded, then `playback` failed with `output_unavailable` | The client received audio. Check its output device. |
| `media_connect` timed out, then `playback` recovered with `retries=1` | The second attempt started playback. The timeout and delay remain visible. |
| Admission succeeded, no client evidence followed | Check disconnects and `diagnostics.drop`. The log cannot identify the cause. |

One microphone supplying fresh packets and decoded samples can satisfy `voice.join`. It cannot confirm that every participant came through. Desktop playback confirms the output callback consumed new samples with both master and voice volume above zero. For a watched screen share, check `voice.streamAudio` separately. iOS checks decoded buffers, the running engine and output route, or the simulator's manual rendering mode. Neither platform proves the listener heard sound.

For desktop mixer changes, search for `voice.mix` around the same time under the listener’s username. Each committed change has its own trace. `mix_master` affects all output, `mix_voice` affects one person’s microphone and `mix_stream` affects their share audio independently. `muted` includes zero volume. `storage` means the change took effect locally but the app could not save it. The event omits the other person’s identity and the exact volume.

Restoring saved levels does not emit a new `voice.mix` event. If playback is `suppressed` at join, check earlier sessions for mixer changes. The playback event alone cannot tell you which control silenced the audio.

`first_video` confirms decoding only. Neither client can confirm that the display presented a frame. Streaming attachments report one first transfer per playback plus failures, rather than every successful range request.

Clients only send typed records over their authenticated socket. Sign-in attempts stay local on the client. The API reports its own authentication results without the submitted name. It adds the signed-in username, never a name from a batch. It writes `username_omitted: true` for names over 64 bytes or containing anything except letters, digits, `_` and `-`. Treat the output as personal data. Client observations are reports from a device, not audit evidence. Direct conversations have no channel ID in these logs.

Each session holds up to 96 records in memory, including one batch in flight. Successes expire after one minute and failures after ten minutes. Failures displace routine successes. Sign-out and account or server changes discard queued records. The client sends up to 12 records every 350 ms and retries unconfirmed records once. A WebSocket pong confirms transport only. Deduplicate retries by `span_id`.

The API accepts up to 8 KiB per batch and 20 batches per five seconds per account. A malformed or expired record invalidates the entire batch. For `diagnostics.drop`, check `count_unit`: clients count events and the API counts batches because it cannot trust a rejected batch's contents. An `interrupted` count means delivery went unconfirmed. The API may have logged those records before the connection dropped.

## When calls fail

`retrying LiveKit voice enforcement` means LiveKit has not confirmed a change to publishing rights or a removal (`removing: true`). Media may still flow. The warning uses the general `livekit_error` code.

If a revocation or removal is still outstanding after eight seconds, Ripcord finishes the current admin request (up to five seconds) and tries to disconnect just that participant through local signalling (two-second timeout). `LiveKit voice session displaced` means LiveKit accepted a temporary connection with the same identity and no media rights. Ripcord removes the displaced seat from the call roster even if the client never sends `voice.leave`. The user can rejoin with current permissions. An already reserved replacement seat survives. This does not restart LiveKit. Granting more rights alone never triggers a disconnect.

**Alert on the first `ERROR` with `fields.code` equal to `livekit_cutoff_unconfirmed`.** Both the admin request and the signalling fallback failed. Ripcord keeps retrying without repeating the error while the same cutoff remains outstanding. On older servers, match the message `LiveKit voice cutoff unconfirmed; media may still flow` instead.

If immediate isolation is essential, stop the affected server instance. This interrupts everyone on it. Otherwise, check loopback connectivity to the supervised child and whether an HTTP proxy is intercepting local requests. To review recent enforcement attempts:

```sh
docker logs --since 15m ripcord 2>&1 | jq -c 'select(.fields.enforcement_id) | {timestamp,level} + (.fields | {enforcement_id,channel_id,removing,retries,code,message})'
```

Match the server instance and `enforcement_id`, since several participants can lose access in the same channel. Look for `LiveKit voice session displaced` or `LiveKit voice enforcement recovered` (logged at `INFO`). Recovery means LiveKit confirmed the latest permissions or removal, or the participant was absent. Permissions may have changed again. Neither silence nor a rejected reconnect proves an existing stream stopped.

Signalling rejects obsolete seats and tokens with revoked publishing rights with `401`. A replacement waits up to five seconds for an outstanding cutoff in the same room before getting `503` or a client timeout. If both control paths failed, other rooms can also return `503` for that account until the previous session clears.

1. Look for `livekit-server ready`. If the child repeatedly exits before readiness, check that `RIPCORD_LIVEKIT_BIN` is executable and that no other service occupies `RIPCORD_RTC_PORT` on TCP or UDP.
2. If joining fails, check that the HTTPS proxy passes WebSocket upgrades for `/rtc`. If people join but hear nothing, check `RIPCORD_RTC_IP` from the affected network. Forward the **same** media port on TCP and UDP through the firewall, router and container, outside the HTTP proxy. Restart after changing the announced address or its DNS record.
3. Reproduce with two disposable accounts. For video, set `RUST_LOG=info,ripcord_desktop::stats=debug` on both desktops. Compare sender `source`, `encoded` and `sent` rates with receiver `fps`, `lost` and `freezes`. Healthy sending with rising receiver loss points to the network.

Readiness alone cannot confirm media delivery. LiveKit’s raw logs can expose peer addresses and credentials. If deeper inspection is necessary, use a separate isolated test instance with synthetic media and fresh test credentials. Never copy the running server’s `LIVEKIT_CONFIG`, publish raw logs or expose the debug port.

## Retention

Ripcord checks SQLite at startup and once a minute while running. It removes ordinary activity records at 7 days and security events, including account, access and moderation changes, at 30 days. It writes no new login records and applies the 30-day cutoff to legacy logins. Older installations can still have historical addresses or private details until those records expire. These limits do not delete messages or files.

Operators control reverse proxy logs, container output, system logs and backups. Ripcord cannot expire those copies. Disable request logging or omit addresses, URLs, headers and bodies. Restrict access, set short retention for captured output and expire encrypted backups separately. Never redirect the output of `ripcord-server owner-code` to a log.
