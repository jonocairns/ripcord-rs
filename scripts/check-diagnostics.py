"""Check disposable native or Docker output before printing any failure logs."""

import json
import re
import sqlite3
import sys
from collections import defaultdict
from pathlib import Path


def check_voice(log, app):
    # Only the two-person app flow uses this name. In particular do not
    # accept the peer, reconnect tests, or the injected fault traces.
    user = r"ios-hear-[0-9a-f]{8}" if app == "ios" else r"verahear[0-9]+"
    platforms = {"ios"} if app == "ios" else {"linux", "macos", "windows"}
    traces = defaultdict(set)
    for line in log.read_bytes().splitlines(keepends=True):
        if not line.endswith(b"\n"):  # The server is still running.
            continue
        event = json.loads(line)["fields"]
        if event.get("operation") != "voice.join" or not re.fullmatch(user, event.get("username", "")):
            continue
        source = event["source"]
        if source == "client" and event["platform"] not in platforms:
            continue
        if event["reason"] == "ok" and event.get("channel_id", 0) > 0:
            key = (event["trace_id"], event["username"], event["channel_id"])
            traces[key].add((source, event["stage"]))
    required = {("server", "permission"), ("client", "media_connect"), ("client", "subscribe"),
                ("client", "first_audio"), ("client", "playback")}
    if not any(required <= stages for stages in traces.values()):
        missing = required - max(traces.values(), key=lambda stages: len(stages & required), default=set())
        sys.exit(f"{app} voice.join missing from one trace: {sorted(missing)}")
    print(f"PASS  {app} voice.join correlated permission, connection, subscription, first audio and playback")


if sys.argv[1] == "--voice":
    check_voice(Path(sys.argv[2]), sys.argv[3])
    sys.exit(0)

work = Path(sys.argv[1]).resolve()
allowed = set("event_ms received_ms trace_id span_id parent_span_id operation platform channel_id "
              "stage reason duration_ms elapsed_ms retries count count_unit source outcome username username_omitted code".split())
private = re.compile(
    r"rc-owner-|rc-canary|Secret token:|New password:|forgotten-join-password|"
    r"e2e-expired|eyJ[\w-]+\.|accessToken=|otpauth://|\b(?:\d{1,3}\.){3}\d{1,3}\b|::1\b"
)
for output in work.glob("*.out"):
    if output.stat().st_size:
        sys.exit(f"unexpected server stdout: {output.name}")
for log in work.glob("*.log"):
    for number, line in enumerate(log.read_text().splitlines(), 1):
        if private.search(line):
            sys.exit(f"private data in {log.name}:{number}")
        if line.startswith("{"):
            fields = json.loads(line).get("fields", {})
            if "user_id" in fields or ("trace_id" in fields and set(fields) - allowed):
                sys.exit(f"unexpected diagnostic fields in {log.name}:{number}")
            if log.name == "client-json.log" and "username" in fields:
                sys.exit(f"local identity in {log.name}:{number}")

# The EXIT traps pass their status. Don't hide a startup failure behind
# missing events from later in the suite when checking a failed run.
if len(sys.argv) > 2 and sys.argv[2] != "0":
    sys.exit(0)

# Owner setup always rejects a bad invite, even in a filtered run.
fresh = next(work.glob("rc-e2e-fresh-*.log"), work / "fresh.log")
events = []
for number, line in enumerate(fresh.read_text().splitlines(), 1):
    try:
        events.append(json.loads(line)["fields"])
    except (json.JSONDecodeError, KeyError, TypeError):
        sys.exit(f"unexpected server output in {fresh.name}:{number} (check for panic or startup failure)")
if not any(e.get("operation") == "/login" and e.get("code") == 403 for e in events):
    sys.exit("missing login failure diagnostic")
if not any(e.get("message") == "livekit-server ready" for e in events):
    sys.exit("missing LiveKit readiness diagnostic")

# A filtered run that skipped the fault injections has no expected channels.
expected = work / "diagnostic-channels.json"
if expected.exists():
    text, voice = json.loads(expected.read_text())
    traces = defaultdict(list)
    for e in events:
        if e.get("username") == "iris" and e.get("operation") in ("messages.send", "voice.join"):
            traces[e["trace_id"]].append(e)
    confirmed = set()
    for trace, rows in traces.items():
        requests = [r for r in rows if r["source"] == "client" and r["stage"] == "request"]
        if not requests:  # The request under rate limiting can be server-only.
            continue
        if len(requests) != 1 or len({r["span_id"] for r in rows}) != len(rows):
            sys.exit("reused action or span id")
        op = requests[0]["operation"]
        channel = text if op == "messages.send" else voice
        if any(r.get("channel_id") != channel or r["operation"] != op for r in rows):
            sys.exit("wrong diagnostic channel or action")
        server = [r for r in rows if r["source"] == "server"]
        if len(server) != 1 or server[0]["parent_span_id"] != requests[0]["span_id"]:
            sys.exit("missing correlated API span")
        reason = server[0]["reason"]
        stages = {(r["stage"], r["reason"]) for r in rows if r["source"] == "client"}
        if ("acknowledge", reason) not in stages:
            sys.exit("missing acknowledgement or refusal")
        if op == "messages.send" or reason == "forbidden":
            confirmed.add((op, reason))
        elif {("media_connect", "ok"), ("subscribe", "ok"), ("first_audio", "ok")} <= stages:
            if ("playback", "output_unavailable") in stages:
                confirmed.add((op, "output"))
            if any(r["stage"] == "media_connect" and r["reason"] == "timeout" and r["duration_ms"] >= 450 for r in rows) and any(
                    r["stage"] == "playback" and r["outcome"] == "recovered" and r["retries"] == 1 for r in rows):
                confirmed.add((op, "recovered"))
    required = {("messages.send", "ok"), ("messages.send", "forbidden"), ("voice.join", "forbidden"),
                ("voice.join", "output"), ("voice.join", "recovered")}
    if required - confirmed:
        sys.exit(f"missing diagnostic evidence: {required - confirmed}")
    if not any(e.get("username_omitted") and "username" not in e and e.get("stage") == "initial_state" for e in events):
        sys.exit("missing legacy username omission marker")
    if not any(e.get("username") == "iris" and e.get("operation") == "disconnect" and e.get("reason") == "interrupted" for e in events):
        sys.exit("missing abrupt disconnect diagnostic")
    drops = {e["reason"] for e in events if e.get("operation") == "diagnostics.drop" and e["source"] == "server"
             and e.get("username") == "iris" and e.get("count_unit") == "batches"}
    if not {"too_large", "malformed", "rate_limited"} <= drops:
        sys.exit("missing diagnostic drop reasons")
    if any(e.get("operation") == "voice.output" and e.get("username") in (None, "iris") for e in events):
        sys.exit("unauthenticated or forged diagnostic accepted")
    print("PASS  correlated sends, voice refusal, output failure, recovery and batch rejection")

# The Rust server doesn't write the legacy logins table. Check fresh
# databases only: the v2.8 fixture can contain pre-existing records.
for path in work.glob("*/db.sqlite"):
    if path.parent.name == "fixture":
        continue
    db = sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)
    if db.execute("SELECT 1 FROM logins LIMIT 1").fetchone():
        sys.exit("unexpected legacy login record")
    for kind, ip, details in db.execute("SELECT type, ip, details FROM activity_log"):
        if ip is not None or private.search(kind) or (details and private.search(details)):
            sys.exit("private data in activity log")
        if details and db.execute("SELECT 1 FROM json_tree(?) WHERE type = 'text'", (details,)).fetchone():
            sys.exit("unexpected text or fingerprint in activity details")
    db.close()
print("PASS  private diagnostics and credential-free output")
