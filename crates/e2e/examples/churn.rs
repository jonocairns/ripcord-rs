//! Screen-share churn against livekit-server, for measuring its memory. Not
//! part of the suite: it takes about eight minutes and is a heavy run (take
//! the shared heavy-run lock). See `rust/spikes/livekit/RESULTS.md`.
//!
//! Starts its own ripcord-server (and so livekit-server). In one room that
//! never empties, with one sharer and three listeners: mute/unmute of one
//! published share without simulcast, unpublish/republish without
//! simulcast, the same with simulcast, then the sharer leaves while the
//! listeners stay. Then everyone leaves and eight participants each hold a
//! muted, published share. Records livekit-server's RSS and Go heap figures
//! after a forced GC at each step.
//!
//! A watchdog aborts, killing the server and LiveKit, if this process or
//! VTEncoderXPCService/VTDecoderXPCService passes 2 GB, or free disk falls
//! under 15 GB.
//!
//! Env: BIN (ripcord-server), RIPCORD_LIVEKIT_BIN (passed to the server),
//! DATA, OUT, PORT (4991), DEBUG_PORT (6060), CYCLES per phase (50),
//! CODEC (vp8|h264), SIZE (640x360), LEAVE_SECS (120). At 1920x1080 the
//! harness's own footprint grows about 70 MB per unpublish and the watchdog
//! stops it within 30 cycles.

use std::{
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use livekit::{options::VideoCodec, prelude::TrackSource};
use ripcord_client::{
    Auth,
    protocol::{ChannelKind, Empty, http::LoginResponse, voice::VoiceLeave},
};
use ripcord_e2e::peer::{Media, Peer};

const LIMIT_KB: u64 = 2 * 1024 * 1024;
const MIN_FREE_KB: u64 = 15 * 1024 * 1024;

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.into())
}

fn run(cmd: &str, args: &[&str]) -> String {
    std::process::Command::new(cmd)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn rss_kb(pid: u32) -> u64 {
    run("ps", &["-o", "rss=", "-p", &pid.to_string()])
        .trim()
        .parse()
        .unwrap_or(0)
}

fn livekit_pid(data: &std::path::Path) -> u32 {
    std::fs::read_to_string(data.join("livekit-server.pid"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// `top`'s MEM (physical footprint) in KB, e.g. "1635M", "12G+", "980K-".
fn parse_mem(mem: &str) -> u64 {
    let mem = mem.trim_end_matches(['+', '-']);
    let (num, unit) = mem.split_at(mem.len().saturating_sub(1));
    let num: f64 = num.parse().unwrap_or(0.0);
    (match unit {
        "K" => num,
        "M" => num * 1024.0,
        "G" => num * 1024.0 * 1024.0,
        "B" => num / 1024.0,
        _ => 0.0,
    }) as u64
}

/// Footprints in KB: this process, livekit-server, and the VideoToolbox
/// encoder and decoder services (summed over instances).
fn footprints(livekit: u32) -> (u64, u64, u64, u64) {
    let me = std::process::id();
    let (mut own, mut lk, mut enc, mut dec) = (0, 0, 0, 0);
    for line in run("top", &["-l", "1", "-stats", "pid,command,mem"]).lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (Some(pid), Some(mem)) = (
            fields.first().and_then(|p| p.parse::<u32>().ok()),
            fields.last(),
        ) else {
            continue;
        };
        let kb = parse_mem(mem);
        if pid == me {
            own = kb;
        } else if pid == livekit {
            lk = kb;
        } else if line.contains("VTEncoder") {
            enc += kb;
        } else if line.contains("VTDecoder") {
            dec += kb;
        }
    }
    (own, lk, enc, dec)
}

fn free_disk_kb() -> u64 {
    run("df", &["-k", "."])
        .lines()
        .nth(1)
        .and_then(|l| l.split_whitespace().nth(3)?.parse().ok())
        .unwrap_or(0)
}

/// Stops the server, then makes sure it and LiveKit are gone.
fn cleanup(server: u32, data: &std::path::Path) {
    let livekit = livekit_pid(data);
    run("kill", &["-TERM", &server.to_string()]);
    std::thread::sleep(Duration::from_secs(3));
    run("kill", &["-KILL", &server.to_string()]);
    if livekit != 0 && run("ps", &["-o", "comm=", "-p", &livekit.to_string()]).contains("livekit") {
        run("kill", &["-KILL", &livekit.to_string()]);
    }
}

/// Saves the live heap profile (after a GC) and returns its MemStats figures.
async fn snapshot(debug: &str, out: &str, tag: &str) -> Result<String> {
    let http = reqwest::Client::new();
    let text = http
        .get(format!("{debug}/debug/pprof/heap?gc=1&debug=1"))
        .send()
        .await?
        .text()
        .await?;
    std::fs::write(format!("{out}/heap-{tag}.txt"), &text)?;
    let bytes = http
        .get(format!("{debug}/debug/pprof/heap?gc=1"))
        .send()
        .await?
        .bytes()
        .await?;
    std::fs::write(format!("{out}/heap-{tag}.pb.gz"), &bytes)?;
    let stat = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("# {name} = ")))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map_or(0, |b| b / 1024)
    };
    Ok(format!(
        "{},{},{},{},{},{}",
        stat("HeapAlloc"),
        stat("HeapInuse"),
        stat("HeapIdle"),
        stat("HeapReleased"),
        stat("HeapSys"),
        stat("Sys")
    ))
}

#[tokio::main]
async fn main() -> Result<()> {
    let bin = env("BIN", "ripcord-server");
    let data = PathBuf::from(env("DATA", "data"));
    let out = env("OUT", "out");
    let port = env("PORT", "4991");
    let debug_port = env("DEBUG_PORT", "6060");
    let cycles: usize = env("CYCLES", "50").parse()?;
    let leave = Duration::from_secs(env("LEAVE_SECS", "120").parse()?);
    let codec = match env("CODEC", "vp8").as_str() {
        "h264" => VideoCodec::H264,
        _ => VideoCodec::VP8,
    };
    let (w, h) = env("SIZE", "640x360")
        .split_once('x')
        .map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap()))
        .context("SIZE")?;
    std::fs::create_dir_all(&out)?;
    if free_disk_kb() < MIN_FREE_KB {
        bail!("under 15 GB free; not starting");
    }

    let log = std::fs::File::create(format!("{out}/server.log"))?;
    let server = tokio::process::Command::new(&bin)
        .env("RIPCORD_DATA_DIR", &data)
        .env("RIPCORD_HOST", "127.0.0.1")
        .env("RIPCORD_PORT", &port)
        .env("RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE", "1000")
        .env("RIPCORD_RTC_PORT", "0")
        .env("RIPCORD_LIVEKIT_DEBUG_PORT", &debug_port)
        .env("RUST_LOG", "info")
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .kill_on_drop(true)
        .spawn()?;
    let server_pid = server.id().context("server pid")?;
    let url = format!("http://127.0.0.1:{port}");
    let debug = format!("http://127.0.0.1:{debug_port}");

    // Ctrl-C or SIGTERM stops the server and LiveKit too.
    {
        let data = data.clone();
        tokio::spawn(async move {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            eprintln!("interrupted; stopping the server");
            cleanup(server_pid, &data);
            std::process::exit(130);
        });
    }

    let phase = Arc::new(Mutex::new(("start".to_string(), 0usize)));
    let t0 = Instant::now();
    // The watchdog, which also logs memory every 2 s.
    {
        let (phase, data, out) = (phase.clone(), data.clone(), out.clone());
        std::thread::spawn(move || {
            let mut csv = std::fs::File::create(format!("{out}/rss.csv")).unwrap();
            writeln!(
                csv,
                "secs,phase,cycle,livekit_pid,livekit_rss_kb,livekit_footprint_kb,own_kb,vtencoder_kb,vtdecoder_kb,free_disk_kb"
            )
            .unwrap();
            loop {
                let pid = livekit_pid(&data);
                let (own, lk, enc, dec) = footprints(pid);
                let free = free_disk_kb();
                let (name, cycle) = phase.lock().unwrap().clone();
                writeln!(
                    csv,
                    "{:.1},{name},{cycle},{pid},{},{lk},{own},{enc},{dec},{free}",
                    t0.elapsed().as_secs_f64(),
                    rss_kb(pid)
                )
                .unwrap();
                let reason = if own.max(rss_kb(std::process::id())) > LIMIT_KB {
                    Some(format!("the harness reached {own} KB"))
                } else if enc > LIMIT_KB || dec > LIMIT_KB {
                    Some(format!(
                        "VideoToolbox reached {enc} KB encode, {dec} KB decode"
                    ))
                } else if free < MIN_FREE_KB {
                    Some(format!("free disk fell to {free} KB"))
                } else {
                    None
                };
                if let Some(reason) = reason {
                    eprintln!("watchdog: {reason}; aborting");
                    cleanup(server_pid, &data);
                    std::process::exit(2);
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    let auth = Auth::new(&url);
    let mut up = false;
    for _ in 0..100 {
        if auth.info().await.is_ok() {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !up {
        cleanup(server_pid, &data);
        bail!("the server did not answer");
    }
    let result = churn(&url, &debug, &out, cycles, leave, codec, (w, h), &phase, t0).await;
    if let Err(error) = &result {
        eprintln!("churn failed: {error:#}");
    }
    cleanup(server_pid, &data);
    drop(server);
    result
}

async fn login_peer(
    auth: &Auth,
    url: &str,
    name: &str,
    media: Media,
) -> Result<(Peer, ripcord_client::Connection, i64)> {
    let LoginResponse::Ok(tokens) = auth
        .login(&ripcord_client::protocol::http::LoginRequest {
            identity: name.into(),
            password: format!("{name}-password"),
            ..Default::default()
        })
        .await?
    else {
        bail!("2fa")
    };
    let (conn, ready, _events) = auth.connect(&tokens.token).await?;
    let channel = ready
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .context("voice")?
        .id;
    let (peer, _) = Peer::join(&conn, url, channel, media).await?;
    Ok((peer, conn, channel))
}

/// Waits until every listener gets fresh frames of `sharer`'s share.
async fn wait_frames(listeners: &[Peer], sharer: i64) -> Result<()> {
    for listener in listeners {
        listener
            .wait_received(
                sharer,
                TrackSource::Screenshare,
                Duration::from_secs(10),
                "live",
                |r| r.live,
            )
            .await?;
        listener
            .wait_more_frames(
                sharer,
                TrackSource::Screenshare,
                10,
                Duration::from_secs(10),
            )
            .await?;
    }
    Ok(())
}

/// One unpublish and republish of the sharer's screen track.
async fn republish(peers: &[Peer]) -> Result<()> {
    let sharer = peers[0].user_id;
    peers[0].unpublish(TrackSource::Screenshare).await?;
    peers[1]
        .wait_received(
            sharer,
            TrackSource::Screenshare,
            Duration::from_secs(5),
            "stop",
            |r| !r.live,
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    peers[0].publish_screen().await?;
    wait_frames(&peers[1..], sharer).await
}

#[allow(clippy::too_many_arguments)]
async fn churn(
    url: &str,
    debug: &str,
    out: &str,
    cycles: usize,
    leave: Duration,
    codec: VideoCodec,
    size: (u32, u32),
    phase: &Arc<Mutex<(String, usize)>>,
    t0: Instant,
) -> Result<()> {
    let data = PathBuf::from(env("DATA", "data"));
    let mut stats = std::fs::File::create(format!("{out}/memstats.csv"))?;
    writeln!(
        stats,
        "tag,secs,livekit_rss_kb,heap_alloc_kb,heap_inuse_kb,heap_idle_kb,heap_released_kb,heap_sys_kb,sys_kb"
    )?;
    let mut record = async |tag: &str| -> Result<()> {
        let line = snapshot(debug, out, tag).await?;
        let rss = rss_kb(livekit_pid(&data));
        writeln!(
            stats,
            "{tag},{:.0},{rss},{line}",
            t0.elapsed().as_secs_f64()
        )?;
        stats.flush()?;
        println!("{tag}: rss {rss} KB; heap {line}");
        Ok(())
    };
    let set = |name: &str, cycle| *phase.lock().unwrap() = (name.into(), cycle);
    let every = (cycles / 5).max(1);
    tokio::time::sleep(Duration::from_secs(5)).await;
    record("idle").await?;

    // One sharer, without simulcast, and three listeners.
    let auth = Auth::new(url);
    let mut peers = Vec::new();
    let mut channel_id = 0;
    let mut conns = Vec::new();
    for (i, name) in ["churn-sharer", "churn-l1", "churn-l2", "churn-l3"]
        .iter()
        .enumerate()
    {
        let media = Media {
            mic: Some(220.0 + 110.0 * i as f64),
            screen: (i == 0).then_some(size),
            camera: None,
            codec,
            simulcast: false,
        };
        let (peer, conn, channel) = login_peer(&auth, url, name, media).await?;
        channel_id = channel;
        peers.push(peer);
        conns.push(conn);
    }
    let sharer = peers[0].user_id;
    let channel = channel_id;
    wait_frames(&peers[1..], sharer).await?;
    set("call", 0);
    tokio::time::sleep(Duration::from_secs(30)).await;
    record("call").await?;

    // Phase 3: mute and unmute one published track, simulcast off.
    record("mute-000").await?;
    for cycle in 1..=cycles {
        set("mute", cycle);
        peers[0].set_muted(TrackSource::Screenshare, true);
        tokio::time::sleep(Duration::from_millis(500)).await;
        peers[0].set_muted(TrackSource::Screenshare, false);
        wait_frames(&peers[1..], sharer).await?;
        if cycle % every == 0 {
            record(&format!("mute-{cycle:03}")).await?;
        }
    }

    // A fresh sharer session before each republish phase, so one phase's
    // leftovers do not count in the next: the harness's own footprint grew
    // about 70 MB per unpublish at 1080p VP8 (likely the transceiver and
    // encoder the SDK keeps per unpublish), and livekit-server keeps
    // simulcast buffers until the publisher leaves.
    let fresh_sharer = async |peers: &mut Vec<Peer>, simulcast: bool| -> Result<()> {
        let old = peers.remove(0);
        old.close().await;
        let media = Media {
            mic: Some(220.0),
            screen: Some(size),
            camera: None,
            codec,
            simulcast,
        };
        let (peer, _) = Peer::join(&conns[0], url, channel, media).await?;
        peers.insert(0, peer);
        wait_frames(&peers[1..], sharer).await?;
        tokio::time::sleep(Duration::from_secs(10)).await;
        Ok(())
    };

    // Phase 2: unpublish and republish, simulcast off.
    fresh_sharer(&mut peers, false).await?;
    record("single-000").await?;
    for cycle in 1..=cycles {
        set("single", cycle);
        republish(&peers).await?;
        if cycle % every == 0 {
            record(&format!("single-{cycle:03}")).await?;
        }
    }

    // Phase 1: the same with simulcast on, the baseline.
    fresh_sharer(&mut peers, true).await?;
    record("simulcast-000").await?;
    for cycle in 1..=cycles {
        set("simulcast", cycle);
        republish(&peers).await?;
        if cycle % every == 0 {
            record(&format!("simulcast-{cycle:03}")).await?;
        }
    }

    // Phase 4: the sharer leaves; the listeners stay.
    set("sharer-left", cycles);
    conns[0].request::<VoiceLeave>(Empty {}).await?;
    let mut rest = peers.split_off(1);
    peers.pop().unwrap().close().await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    record("sharer-left-30s").await?;
    tokio::time::sleep(leave).await;
    record("sharer-left-end").await?;

    set("left", cycles);
    for conn in &conns[1..] {
        conn.request::<VoiceLeave>(Empty {}).await?;
    }
    for peer in rest.drain(..) {
        peer.close().await;
    }
    drop(conns);
    tokio::time::sleep(Duration::from_secs(25)).await;
    record("left-25s").await?;

    // Phase 5: eight participants each hold a muted, published share. This
    // runs before the server's idle restart could fire (two empty minutes).
    set("eight-muted", 0);
    let mut eight = Vec::new();
    let mut eight_conns = Vec::new();
    for i in 0..8 {
        let name = match i {
            0 => "churn-sharer".to_string(),
            _ => format!("churn-l{i}"),
        };
        let media = Media {
            mic: Some(220.0 + 55.0 * i as f64),
            screen: Some(size),
            camera: None,
            codec,
            simulcast: false,
        };
        let (peer, conn, _) = login_peer(&auth, url, &name, media).await?;
        peer.set_muted(TrackSource::Screenshare, true);
        eight.push(peer);
        eight_conns.push(conn);
    }
    tokio::time::sleep(Duration::from_secs(30)).await;
    record("eight-muted-30s").await?;
    for conn in &eight_conns {
        conn.request::<VoiceLeave>(Empty {}).await?;
    }
    for peer in eight {
        peer.close().await;
    }
    tokio::time::sleep(Duration::from_secs(25)).await;
    record("eight-left-25s").await.ok();
    Ok(())
}
