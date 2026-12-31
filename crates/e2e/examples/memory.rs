//! The figures in `docs/memory.md`. Not part of the suite: a heavy run of
//! about seven minutes (take the shared heavy-run lock).
//!
//! Starts its own server on a fresh data dir, natively (`BIN`) or as a
//! container (`IMAGE`), and measures three phases:
//!
//! 1. idle: a small community (10 users, 4 text channels, 300 messages) with
//!    two clients connected. Samples the server's RSS for `IDLE_SECS`.
//! 2. call: 8 `ripcord-voice-peer` processes join one voice channel, each
//!    with a mic tone and two also sharing 1920x1080. Once every peer
//!    decodes every track, samples the server plus livekit-server for
//!    `STEADY_SECS`.
//! 3. churn: one sharer mutes and unmutes its share `MUTES` times, then the
//!    owner revokes and regrants SHARE_SCREEN `REVOKES` times and the sharer
//!    republishes. Reports the growth per cycle.
//!
//! Writes `rss.csv` and `summary.json` to `OUT` and prints the summary. A
//! watchdog stops the run if a peer, VTEncoderXPCService or
//! VTDecoderXPCService passes a 2 GB footprint, or free disk falls under
//! 10 GB.
//!
//! Env: `VOICE_PEER` (the binary), `BIN` (ripcord-server) or `IMAGE`, `OUT`
//! (memory-out), `PORT` (4991), `RTC_PORT` (40000), `IDLE_SECS` (60),
//! `STEADY_SECS` (150), `MUTES` (30), `REVOKES` (3). Natively the server gets
//! `RIPCORD_LIVEKIT_BIN` from this environment, and livekit-server's Go heap
//! is read after a forced GC at each churn step. A container publishes its
//! ports on 127.0.0.1 and announces 127.0.0.1 for media.

use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use ripcord_client::{
    Auth, Client,
    protocol::{
        ChannelKind, ChannelPermission,
        http::{LoginRequest, LoginResponse},
        methods::{
            ChannelOverrideSubject, CreateChannel, CreateChannelParams, SendMessage,
            SendMessageParams, SetChannelOverride, SetChannelOverrideParams, UpdateChannel,
            UpdateChannelParams,
        },
    },
};
use serde_json::{Value, json};

use ChannelPermission::{Join, ShareScreen, Speak, ViewChannel};

const LIMIT_KB: u64 = 2 * 1024 * 1024;
const MIN_FREE_KB: u64 = 10 * 1024 * 1024;
const PEERS: usize = 8;
const SHARERS: usize = 2;

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.into())
}

fn env_num<T: std::str::FromStr>(name: &str, default: T) -> Result<T> {
    match std::env::var(name) {
        Ok(v) => v.parse().map_err(|_| anyhow!("{name}: bad number {v}")),
        Err(_) => Ok(default),
    }
}

fn run(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn ps_rss_kb(pid: u32) -> u64 {
    if pid == 0 {
        return 0;
    }
    run("ps", &["-o", "rss=", "-p", &pid.to_string()])
        .trim()
        .parse()
        .unwrap_or(0)
}

fn free_disk_kb() -> u64 {
    run("df", &["-k", "."])
        .lines()
        .nth(1)
        .and_then(|l| l.split_whitespace().nth(3)?.parse().ok())
        .unwrap_or(u64::MAX)
}

fn median(values: &[u64]) -> u64 {
    let mut v = values.to_vec();
    v.sort_unstable();
    v.get(v.len() / 2).copied().unwrap_or(0)
}

fn mb(kb: u64) -> f64 {
    kb as f64 / 1024.0
}

enum Server {
    Native { child: Child, data: PathBuf },
    Docker { name: String },
}

impl Server {
    fn start(out: &Path, port: u16, rtc: u16) -> Result<Server> {
        if let Ok(image) = std::env::var("IMAGE") {
            let name = format!("rc-memory-{}", std::process::id());
            let status = Command::new("docker")
                .args(["run", "-d", "--name", &name])
                .args(["-p", &format!("127.0.0.1:{port}:4991")])
                .args(["-p", &format!("127.0.0.1:{rtc}:{rtc}/tcp")])
                .args(["-p", &format!("127.0.0.1:{rtc}:{rtc}/udp")])
                .args(["-e", &format!("RIPCORD_RTC_PORT={rtc}")])
                .args(["-e", "RIPCORD_RTC_IP=127.0.0.1"])
                .args(["-e", "RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE=1000"])
                .args(["-v", &format!("{name}:/root/.config/sharkord"), &image])
                .stdout(Stdio::null())
                .status()?;
            if !status.success() {
                bail!("docker run failed");
            }
            return Ok(Server::Docker { name });
        }
        let data = out.join("data");
        let child = Command::new(env("BIN", "ripcord-server"))
            .env("RIPCORD_DATA_DIR", &data)
            .env("RIPCORD_HOST", "127.0.0.1")
            .env("RIPCORD_PORT", port.to_string())
            .env("RIPCORD_RTC_PORT", rtc.to_string())
            .env("RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE", "1000")
            .env("RIPCORD_LIVEKIT_DEBUG_PORT", "0")
            .env("RUST_LOG", "info")
            .stdout(std::fs::File::create(out.join("server.out"))?)
            .stderr(std::fs::File::create(out.join("server.log"))?)
            .spawn()?;
        Ok(Server::Native { child, data })
    }

    fn owner_code(&self) -> String {
        match self {
            Server::Native { data, .. } => run(
                "env",
                &[
                    &format!("RIPCORD_DATA_DIR={}", data.display()),
                    &env("BIN", "ripcord-server"),
                    "owner-code",
                ],
            ),
            Server::Docker { name } => {
                run("docker", &["exec", name, "ripcord-server", "owner-code"])
            }
        }
    }

    /// The server's and livekit-server's RSS in KiB.
    fn rss_kb(&self) -> (u64, u64) {
        match self {
            Server::Native { child, data } => {
                let livekit = std::fs::read_to_string(data.join("livekit-server.pid"))
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                (ps_rss_kb(child.id()), ps_rss_kb(livekit))
            }
            Server::Docker { name } => {
                let text = run(
                    "docker",
                    &[
                        "exec",
                        name,
                        "sh",
                        "-c",
                        "grep VmRSS /proc/1/status; \
                         grep VmRSS /proc/$(cat /root/.config/sharkord/livekit-server.pid)/status",
                    ],
                );
                let mut kb = text
                    .lines()
                    .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok());
                (kb.next().unwrap_or(0), kb.next().unwrap_or(0))
            }
        }
    }

    /// livekit-server's pprof port, logged at start; native runs only.
    fn debug_url(&self, out: &Path) -> Option<String> {
        let log = std::fs::read_to_string(out.join("server.log")).ok()?;
        let port = log.lines().find_map(|l| {
            let rest = &l[l.find("\"debug_port\":")? + 13..];
            rest[..rest.find(|c: char| !c.is_ascii_digit())?]
                .parse::<u16>()
                .ok()
        })?;
        Some(format!("http://127.0.0.1:{port}"))
    }

    fn stop(self, out: &Path) {
        match self {
            Server::Native { mut child, data } => {
                let livekit =
                    std::fs::read_to_string(data.join("livekit-server.pid")).unwrap_or_default();
                run("kill", &["-TERM", &child.id().to_string()]);
                for _ in 0..50 {
                    if child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                child.kill().ok();
                if !livekit.trim().is_empty() {
                    run("kill", &["-KILL", livekit.trim()]);
                }
            }
            Server::Docker { name } => {
                let logs = Command::new("docker").args(["logs", &name]).output();
                if let Ok(logs) = logs {
                    std::fs::write(out.join("server.log"), logs.stderr).ok();
                }
                run("docker", &["rm", "-f", &name]);
                run("docker", &["volume", "rm", &name]);
            }
        }
    }
}

/// livekit-server's live heap in MB after a forced GC.
async fn heap_mb(debug: &str) -> Result<f64> {
    let text = reqwest::Client::new()
        .get(format!("{debug}/debug/pprof/heap?gc=1&debug=1"))
        .send()
        .await?
        .text()
        .await?;
    text.lines()
        .find_map(|l| l.strip_prefix("# HeapInuse = "))
        .and_then(|v| v.trim().parse::<f64>().ok())
        .map(|b| b / 1048576.0)
        .context("no HeapInuse in the heap profile")
}

/// One `ripcord-voice-peer` process and what it last reported.
struct PeerProc {
    child: Child,
    stdin: ChildStdin,
    out: Arc<Mutex<PeerOut>>,
}

#[derive(Default)]
struct PeerOut {
    user_id: i64,
    /// The latest two `stats` lines, newest last; they are 5 s apart.
    stats: Vec<Value>,
    commands: Vec<Value>,
}

impl PeerProc {
    fn spawn(
        bin: &str,
        url: &str,
        identity: &str,
        share: bool,
        tone: u32,
        log: &Path,
    ) -> Result<Self> {
        let mut cmd = Command::new(bin);
        cmd.args(["--url", url, "--identity", identity])
            .args(["--password", &format!("{identity}-password")])
            .args(["--channel", "Call", "--tone", &tone.to_string()]);
        if share {
            cmd.args(["--size", "1920x1080"]);
        } else {
            cmd.arg("--no-screen");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(log)?)
            .spawn()
            .with_context(|| format!("starting {bin}"))?;
        let stdin = child.stdin.take().context("stdin")?;
        let stdout = child.stdout.take().context("stdout")?;
        let out = Arc::new(Mutex::new(PeerOut::default()));
        let shared = out.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(value) = serde_json::from_str::<Value>(&line.unwrap_or_default()) else {
                    continue;
                };
                let mut out = shared.lock().unwrap();
                match value["event"].as_str() {
                    Some("joined") => out.user_id = value["userId"].as_i64().unwrap_or(0),
                    Some("stats") => {
                        out.stats.push(value);
                        if out.stats.len() > 2 {
                            out.stats.remove(0);
                        }
                    }
                    Some("command") => out.commands.push(value),
                    _ => {}
                }
            }
        });
        Ok(PeerProc { child, stdin, out })
    }

    fn user_id(&self) -> i64 {
        self.out.lock().unwrap().user_id
    }

    fn latest(&self) -> Option<Value> {
        self.out.lock().unwrap().stats.last().cloned()
    }

    /// Sends a stdin command and waits for its answer.
    async fn command(&mut self, line: &str) -> Result<bool> {
        let before = self.out.lock().unwrap().commands.len();
        writeln!(self.stdin, "{line}")?;
        self.stdin.flush()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(answer) = self.out.lock().unwrap().commands.get(before) {
                return Ok(answer["ok"].as_bool() == Some(true));
            }
            if Instant::now() > deadline {
                bail!("no answer to {line}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Whether this peer decodes every expected track from the others.
    fn receives_all(&self, others: &[(i64, bool)]) -> bool {
        let Some(stats) = self.latest() else {
            return false;
        };
        let received = stats["received"].as_array().cloned().unwrap_or_default();
        let has = |from: i64, source: &str, check: &dyn Fn(&Value) -> bool| {
            received.iter().any(|r| {
                r["from"].as_i64() == Some(from)
                    && r["source"] == source
                    && r["live"] == true
                    && check(r)
            })
        };
        others.iter().all(|&(user, shares)| {
            has(user, "Microphone", &|r| {
                r["peak"].as_f64().unwrap_or(0.0) > 0.0
            }) && (!shares
                || has(user, "Screenshare", &|r| {
                    r["width"] == 1920 && r["height"] == 1080
                }))
        })
    }

    /// Frames a second of each screen it decodes, from its last two stats.
    fn screen_fps(&self) -> Vec<f64> {
        let out = self.out.lock().unwrap();
        let [old, new] = &out.stats[..] else {
            return Vec::new();
        };
        let frames = |stats: &Value, from: &Value| {
            stats["received"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|r| r["from"] == *from && r["source"] == "Screenshare")
                .and_then(|r| r["frames"].as_f64())
        };
        new["received"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["source"] == "Screenshare")
            .filter_map(|r| Some((frames(new, &r["from"])? - frames(old, &r["from"])?) / 5.0))
            .collect()
    }
}

impl Drop for PeerProc {
    fn drop(&mut self) {
        run("kill", &["-TERM", &self.child.id().to_string()]);
        for _ in 0..30 {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.child.kill().ok();
    }
}

/// `top`'s MEM (physical footprint) in KiB, e.g. "1635M", "12G+".
fn parse_mem(mem: &str) -> u64 {
    let mem = mem.trim_end_matches(['+', '-']);
    let (num, unit) = mem.split_at(mem.len().saturating_sub(1));
    let num: f64 = num.parse().unwrap_or(0.0);
    (match unit {
        "K" => num,
        "M" => num * 1024.0,
        "G" => num * 1024.0 * 1024.0,
        _ => 0.0,
    }) as u64
}

/// Watches footprints every 5 s: the peers and the VideoToolbox services.
/// Sets `abort` with the reason past a limit; records the largest seen.
fn watchdog(
    peers: Vec<u32>,
    abort: Arc<Mutex<Option<String>>>,
    max: Arc<Mutex<(u64, u64)>>,
    stop: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            for line in run("top", &["-l", "1", "-stats", "pid,command,mem"]).lines() {
                let fields: Vec<&str> = line.split_whitespace().collect();
                let (Some(pid), Some(mem)) = (
                    fields.first().and_then(|p| p.parse::<u32>().ok()),
                    fields.last(),
                ) else {
                    continue;
                };
                let kb = parse_mem(mem);
                let is_vt = line.contains("VTEncoder") || line.contains("VTDecoder");
                if !peers.contains(&pid) && !is_vt {
                    continue;
                }
                let mut max = max.lock().unwrap();
                if is_vt {
                    max.1 = max.1.max(kb);
                } else {
                    max.0 = max.0.max(kb);
                }
                if kb > LIMIT_KB {
                    *abort.lock().unwrap() = Some(format!("{line} is over 2 GB"));
                }
            }
            if free_disk_kb() < MIN_FREE_KB {
                *abort.lock().unwrap() = Some("free disk is under 10 GB".into());
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

async fn sign_in(auth: &Auth, identity: &str) -> Result<Client> {
    let request = LoginRequest {
        identity: identity.into(),
        password: format!("{identity}-password"),
        ..Default::default()
    };
    let LoginResponse::Ok(mut tokens) = auth.login(&request).await? else {
        bail!("{identity} needs 2FA");
    };
    Ok(Client::connect(auth.clone(), &mut tokens).await?)
}

async fn set_override(
    owner: &Client,
    channel_id: i64,
    user_id: i64,
    permissions: &[ChannelPermission],
) -> Result<()> {
    owner
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: ChannelOverrideSubject {
                channel_id,
                user_id: Some(user_id),
                role_id: None,
            },
            permissions: permissions.to_vec(),
        })
        .await?;
    Ok(())
}

async fn wait_sharing(owner: &Client, user: i64, sharing: bool) -> Result<()> {
    let mut changes = owner.subscribe();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = owner.state();
            if state
                .voice
                .get(&user)
                .is_some_and(|m| m.state.sharing_screen == sharing)
            {
                return Ok(());
            }
            changes.changed().await?;
        }
    })
    .await
    .map_err(|_| {
        anyhow!(
            "user {user}'s share did not turn {}",
            if sharing { "on" } else { "off" }
        )
    })?
}

/// The run's samples: elapsed seconds, phase, server and LiveKit RSS.
struct Samples {
    start: Instant,
    csv: std::fs::File,
    abort: Arc<Mutex<Option<String>>>,
}

impl Samples {
    /// Samples once a second for `secs`; returns the combined and server-only
    /// RSS of each sample.
    async fn take(
        &mut self,
        server: &Server,
        phase: &str,
        secs: u64,
    ) -> Result<(Vec<u64>, Vec<u64>, Vec<u64>)> {
        let (mut combined, mut own, mut livekit) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..secs {
            if let Some(reason) = self.abort.lock().unwrap().clone() {
                bail!("watchdog: {reason}");
            }
            let (s, l) = server.rss_kb();
            writeln!(
                self.csv,
                "{:.1},{phase},{s},{l}",
                self.start.elapsed().as_secs_f64()
            )?;
            combined.push(s + l);
            own.push(s);
            livekit.push(l);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Ok((combined, own, livekit))
    }
}

async fn measure(server: &Server, out: &Path, url: &str, summary: &mut Value) -> Result<()> {
    let auth = Auth::new(url);
    let mut ready = false;
    for _ in 0..300 {
        if auth.info().await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !ready {
        bail!("the server did not answer at {url}");
    }
    // A small community: the owner and 9 members, 4 text channels, 300
    // messages, and one private voice channel for the call.
    let mut tokens = ripcord_e2e::setup::owner(
        &auth,
        server.owner_code().trim(),
        "mem-owner",
        &ripcord_e2e::setup::test_password(),
    )
    .await?;
    ripcord_e2e::setup::open(&auth, &tokens).await?;
    let owner = Client::connect(auth.clone(), &mut tokens).await?;
    let mut members = Vec::new();
    for i in 1..=9 {
        members.push(sign_in(&auth, &format!("mem-u{i}")).await?);
    }
    let category = |kind: ChannelKind| {
        owner
            .state()
            .channels
            .values()
            .find(|c| c.kind == kind)
            .and_then(|c| c.category_id)
            .context("no channel of that kind in a category")
    };
    let text_category = category(ChannelKind::Text)?;
    for name in ["off-topic", "announcements"] {
        owner
            .request::<CreateChannel>(CreateChannelParams {
                kind: ChannelKind::Text,
                name: name.into(),
                category_id: text_category,
            })
            .await?;
    }
    let call = owner
        .request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Voice,
            name: "Call".into(),
            category_id: category(ChannelKind::Voice)?,
        })
        .await?
        .id;
    let all = [ViewChannel, Join, Speak, ShareScreen];
    for member in &members[..PEERS] {
        set_override(&owner, call, member.state().me.id, &all).await?;
    }
    owner
        .request::<UpdateChannel>(UpdateChannelParams {
            channel_id: call,
            private: Some(true),
            ..Default::default()
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let text: Vec<i64> = owner
        .state()
        .channels
        .values()
        .filter(|c| c.kind == ChannelKind::Text)
        .map(|c| c.id)
        .collect();
    let senders: Vec<&Client> = std::iter::once(&owner).chain(&members).collect();
    futures_util::future::try_join_all(senders.iter().enumerate().map(|(u, client)| {
        let text = &text;
        async move {
            for n in 0..30 {
                client
                    .request::<SendMessage>(SendMessageParams {
                        channel_id: text[(u + n) % text.len()],
                        content: format!(
                            "Message {n} from member {u}: a typical chat line with **some** \
                             Markdown, a [link](https://example.com) and a little more text."
                        ),
                        files: Vec::new(),
                    })
                    .await?;
            }
            anyhow::Ok(())
        }
    }))
    .await?;
    // Two clients stay connected: the owner and the ninth member.
    let watcher = members.pop().context("members")?;
    drop(members);

    let abort = Arc::new(Mutex::new(None));
    let mut samples = Samples {
        start: Instant::now(),
        csv: std::fs::File::create(out.join("rss.csv"))?,
        abort: abort.clone(),
    };
    writeln!(samples.csv, "secs,phase,server_kb,livekit_kb")?;
    tokio::time::sleep(Duration::from_secs(10)).await;
    let idle_secs = env_num("IDLE_SECS", 60)?;
    let (_, idle_server, idle_livekit) = samples.take(server, "idle", idle_secs).await?;
    summary["idle"] = json!({
        "secs": idle_secs,
        "server_mb_median": mb(median(&idle_server)),
        "server_mb_max": mb(*idle_server.iter().max().unwrap_or(&0)),
        "livekit_mb_median": mb(median(&idle_livekit)),
    });
    println!("idle: {}", summary["idle"]);

    // The call.
    let bin = env("VOICE_PEER", "ripcord-voice-peer");
    let mut peers = Vec::new();
    for i in 0..PEERS {
        let identity = format!("mem-u{}", i + 1);
        let log = out.join(format!("peer-{}.log", i + 1));
        peers.push(PeerProc::spawn(
            &bin,
            url,
            &identity,
            i < SHARERS,
            300 + 50 * i as u32,
            &log,
        )?);
    }
    let max_footprint = Arc::new(Mutex::new((0, 0)));
    let stop_watchdog = Arc::new(AtomicBool::new(false));
    watchdog(
        peers.iter().map(|p| p.child.id()).collect(),
        abort.clone(),
        max_footprint.clone(),
        stop_watchdog.clone(),
    );
    let result = async {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(reason) = abort.lock().unwrap().clone() {
                bail!("watchdog: {reason}");
            }
            let ids: Vec<(i64, bool)> = peers
                .iter()
                .enumerate()
                .map(|(i, p)| (p.user_id(), i < SHARERS))
                .collect();
            let all_flowing = ids.iter().all(|(id, _)| *id != 0)
                && peers.iter().enumerate().all(|(i, p)| {
                    let others: Vec<_> = ids
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| *j != i)
                        .map(|(_, o)| *o)
                        .collect();
                    p.receives_all(&others)
                });
            if all_flowing {
                break;
            }
            if Instant::now() > deadline {
                bail!("not every peer decoded every track within 90 s");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let steady_secs = env_num("STEADY_SECS", 150)?;
        let (steady, steady_server, steady_livekit) =
            samples.take(server, "call", steady_secs).await?;
        let fps: Vec<f64> = peers.iter().flat_map(|p| p.screen_fps()).collect();
        let still_flowing = peers.iter().enumerate().all(|(i, p)| {
            let others: Vec<_> = peers
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(j, o)| (o.user_id(), j < SHARERS))
                .collect();
            p.receives_all(&others)
        });
        if !still_flowing {
            bail!("media stopped flowing during the steady call");
        }
        summary["call"] = json!({
            "secs": steady_secs,
            "participants": PEERS,
            "shares_1080p": SHARERS,
            "screen_subscriptions": fps.len(),
            "screen_fps_min": fps.iter().copied().fold(f64::INFINITY, f64::min),
            "combined_mb_median": mb(median(&steady)),
            "combined_mb_max": mb(*steady.iter().max().unwrap_or(&0)),
            "server_mb_median": mb(median(&steady_server)),
            "livekit_mb_median": mb(median(&steady_livekit)),
        });
        println!("call: {}", summary["call"]);

        // Churn on the first sharer, with the call still running.
        let debug = server.debug_url(out);
        let heap = || async {
            match &debug {
                Some(url) => heap_mb(url).await.ok(),
                None => None,
            }
        };
        let before_rss = median(&steady[steady.len().saturating_sub(10)..]);
        let before_heap = heap().await;
        let sharer = peers[0].user_id();
        let mutes = env_num("MUTES", 30)?;
        for _ in 0..mutes {
            if !peers[0].command("mute screen").await? {
                bail!("mute failed");
            }
            wait_sharing(&owner, sharer, false).await?;
            if !peers[0].command("unmute screen").await? {
                bail!("unmute failed");
            }
            wait_sharing(&owner, sharer, true).await?;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        let (after_mutes, _, _) = samples.take(server, "after-mutes", 10).await?;
        let mutes_heap = heap().await;
        let revokes = env_num("REVOKES", 3)?;
        for _ in 0..revokes {
            set_override(&owner, call, sharer, &[ViewChannel, Join, Speak]).await?;
            wait_sharing(&owner, sharer, false).await?;
            // The peer drops its revoked publication; its stats show it.
            let deadline = Instant::now() + Duration::from_secs(15);
            while peers[0].latest().is_none_or(|s| {
                s["publishing"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|s| s == "Screenshare"))
            }) {
                if Instant::now() > deadline {
                    bail!("the sharer kept its revoked share");
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            set_override(&owner, call, sharer, &all).await?;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !peers[0].command("publish screen").await? {
                if Instant::now() > deadline {
                    bail!("the regranted share could not republish");
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            wait_sharing(&owner, sharer, true).await?;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        let (after_revokes, _, _) = samples.take(server, "after-revokes", 10).await?;
        let revokes_heap = heap().await;
        let (m, r) = (median(&after_mutes), median(&after_revokes));
        summary["churn"] = json!({
            "mute_cycles": mutes,
            "revoke_cycles": revokes,
            "combined_mb_before": mb(before_rss),
            "combined_mb_after_mutes": mb(m),
            "combined_mb_after_revokes": mb(r),
            "rss_mb_per_mute_cycle": (mb(m) - mb(before_rss)) / mutes.max(1) as f64,
            "rss_mb_per_revoke_cycle": (mb(r) - mb(m)) / revokes.max(1) as f64,
            "livekit_heap_mb": [before_heap, mutes_heap, revokes_heap],
        });
        println!("churn: {}", summary["churn"]);
        anyhow::Ok(())
    }
    .await;
    stop_watchdog.store(true, Ordering::SeqCst);
    let (peer_max, vt_max) = *max_footprint.lock().unwrap();
    summary["harness"] = json!({
        "peer_footprint_mb_max": mb(peer_max),
        "videotoolbox_footprint_mb_max": mb(vt_max),
    });
    drop(peers);
    drop(watcher);
    result
}

#[tokio::main]
async fn main() -> Result<()> {
    let out = PathBuf::from(env("OUT", "memory-out"));
    std::fs::create_dir_all(&out)?;
    if free_disk_kb() < 15 * 1024 * 1024 {
        bail!("under 15 GB free; not starting");
    }
    let port: u16 = env_num("PORT", 4991)?;
    let rtc: u16 = env_num("RTC_PORT", 40000)?;
    let server = Server::start(&out, port, rtc)?;
    let mut summary = json!({
        "where": if matches!(server, Server::Docker { .. }) { "docker" } else { "native" },
    });
    let result = measure(
        &server,
        &out,
        &format!("http://127.0.0.1:{port}"),
        &mut summary,
    )
    .await;
    server.stop(&out);
    std::fs::write(
        out.join("summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    result
}
