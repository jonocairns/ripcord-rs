//! `ripcord-voice-peer`: a synthetic participant that signs in to a Ripcord
//! server, joins a voice channel, publishes a microphone tone and a generated
//! screen share, and decodes everything it receives. It stays in the call
//! until it gets SIGINT or SIGTERM, takes its seat back after a WebSocket
//! drop, and rejoins after its LiveKit session ends.
//!
//! ```text
//! ripcord-voice-peer --url http://127.0.0.1:4991 --identity bot --password bot-password \
//!     [--channel "General Voice"] [--no-mic] [--no-screen] [--size 1920x1080] \
//!     [--camera 1280x720] [--tone 440]
//! ```
//!
//! Set `RIPCORD_VOICE_PEER_PASSWORD` instead of `--password` to keep the
//! password out of the process list.
//! Video publishes without simulcast, as the clients do. `--camera` adds a
//! generated camera; there is none by default.
//!
//! The account registers on first sign-in when the server allows it. Without
//! `--channel` it joins the first voice channel it can see. It prints one JSON
//! line when it joins, `{"event":"joined",...}`, then a `"stats"` line every
//! 5 s with what it decoded from each publisher.
//!
//! It reads commands from stdin, one per line, and answers each with a
//! `"command"` line: `mute screen|camera`, `unmute screen|camera` (the track
//! stays published, as the clients do), and `publish screen|camera` (after a
//! revoke and a regrant).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use livekit::prelude::TrackSource;
use ripcord_client::{
    Auth, Client, Status,
    protocol::{
        ChannelKind,
        http::{LoginRequest, LoginResponse},
        voice::{VoiceJoin, VoiceJoinOutput, VoiceJoinParams, VoiceRestoreOrJoin},
    },
};
use ripcord_e2e::peer::{Media, Peer};
use serde_json::json;

struct Args {
    url: String,
    identity: String,
    password: String,
    channel: Option<String>,
    media: Media,
}

fn usage() -> ! {
    eprintln!(
        "usage: ripcord-voice-peer --url URL --identity NAME --password PASSWORD \
         [--channel NAME|ID] [--no-mic] [--no-screen] [--size WxH] [--camera WxH] [--tone HZ]"
    );
    std::process::exit(2)
}

fn parse() -> Result<Args> {
    let mut args = std::env::args().skip(1);
    let (mut url, mut identity, mut password, mut channel) = (None, None, None, None);
    let mut media = Media {
        mic: Some(440.0),
        screen: Some((1920, 1080)),
        ..Default::default()
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| usage());
        match arg.as_str() {
            "--url" => url = Some(value()),
            "--identity" => identity = Some(value()),
            "--password" => password = Some(value()),
            "--channel" => channel = Some(value()),
            "--no-mic" => media.mic = None,
            "--no-screen" => media.screen = None,
            "--tone" => media.mic = Some(value().parse().context("--tone")?),
            "--size" => {
                let size = value();
                let (w, h) = size.split_once('x').context("--size is WxH")?;
                media.screen = Some((w.parse()?, h.parse()?));
            }
            "--camera" => {
                let size = value();
                let (w, h) = size.split_once('x').context("--camera is WxH")?;
                media.camera = Some((w.parse()?, h.parse()?));
            }
            "-h" | "--help" => usage(),
            other => bail!("unknown argument {other}"),
        }
    }
    let password = password.or_else(|| std::env::var("RIPCORD_VOICE_PEER_PASSWORD").ok());
    let (Some(url), Some(identity), Some(password)) = (url, identity, password) else {
        usage()
    };
    Ok(Args {
        url,
        identity,
        password,
        channel,
        media,
    })
}

async fn join(
    client: &Client,
    args: &Args,
    channel_id: i64,
    restore: bool,
) -> Result<VoiceJoinOutput> {
    let params = VoiceJoinParams {
        channel_id,
        ..Default::default()
    };
    Ok(if restore {
        client.request::<VoiceRestoreOrJoin>(params).await?
    } else {
        client.request::<VoiceJoin>(params).await?
    })
    .inspect(|joined| {
        println!(
            "{}",
            json!({
                "event": "joined",
                "url": args.url,
                "userId": client.state().me.id,
                "channelId": joined.channel_id,
                "identity": joined.identity,
                "restored": joined.restored,
                "sources": joined.sources,
            })
        );
    })
}

async fn command(peer: &Peer, line: &str) -> Result<()> {
    let (verb, source) = line
        .split_once(' ')
        .context("expected a verb and a source")?;
    let source = match source {
        "screen" => TrackSource::Screenshare,
        "camera" => TrackSource::Camera,
        other => bail!("unknown source {other}"),
    };
    match verb {
        "mute" => peer.set_muted(source, true),
        "unmute" => peer.set_muted(source, false),
        "publish" if source == TrackSource::Screenshare => peer.publish_screen().await?,
        "publish" => peer.publish_camera().await?,
        other => bail!("unknown command {other}"),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse()?;
    let auth = Auth::new(&args.url);
    let request = LoginRequest {
        identity: args.identity.clone(),
        password: args.password.clone(),
        ..Default::default()
    };
    let LoginResponse::Ok(mut tokens) = auth.login(&request).await? else {
        bail!(
            "{} has 2FA enabled; use an account without it",
            args.identity
        );
    };
    let client = Client::connect(auth, &mut tokens).await?;
    let state = client.state();
    let channel = state
        .visible_channels()
        .into_iter()
        .filter(|c| c.kind == ChannelKind::Voice)
        .find(|c| {
            args.channel
                .as_ref()
                .is_none_or(|want| *want == c.name || *want == c.id.to_string())
        })
        .with_context(|| format!("no voice channel {:?} visible", args.channel))?
        .id;

    let joined = join(&client, &args, channel, false).await?;
    let mut peer = Peer::connect(&args.url, &joined, args.media).await?;
    let mut changes = client.subscribe();
    let mut was_connected = true;
    let mut stats = tokio::time::interval(Duration::from_secs(5));
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    // A plain thread, since tokio's stdin read would hold up exit until the
    // next line arrives.
    let (command_tx, mut commands) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if command_tx.send(line).is_err() {
                break;
            }
        }
    });
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = term.recv() => break,
            Some(line) = commands.recv() => {
                let result = command(&peer, line.trim()).await;
                println!("{}", json!({
                    "event": "command",
                    "command": line.trim(),
                    "ok": result.is_ok(),
                    "error": result.err().map(|e| format!("{e:#}")),
                }));
            }
            _ = stats.tick() => {
                let received: Vec<_> = peer
                    .all_received()
                    .into_iter()
                    .map(|(user, source, r)| json!({
                        "from": user,
                        "source": format!("{source:?}"),
                        "frames": r.frames,
                        "width": r.width,
                        "height": r.height,
                        "peak": r.peak,
                        "loud": r.loud,
                        "live": r.live,
                    }))
                    .collect();
                println!("{}", json!({
                    "event": "stats",
                    "publishing": peer.publishing().iter().map(|s| format!("{s:?}")).collect::<Vec<_>>(),
                    "received": received,
                }));
            }
            changed = changes.changed() => {
                changed?;
                match client.status() {
                    // The WebSocket came back: take the seat back while its
                    // grace period lasts. LiveKit media never stopped.
                    Status::Connected if !was_connected => {
                        was_connected = true;
                        if let Err(error) = join(&client, &args, channel, true).await {
                            eprintln!("restoring the voice seat failed: {error:#}");
                        }
                    }
                    Status::Connected => {}
                    Status::Reconnecting => was_connected = false,
                    Status::Stopped(info) => bail!("signed out: {} {}", info.code, info.reason),
                }
            }
        }
        if let Some(reason) = peer.disconnected() {
            eprintln!("LiveKit session ended ({reason}); rejoining");
            tokio::time::sleep(Duration::from_secs(1)).await;
            let joined = join(&client, &args, channel, false).await?;
            peer = Peer::connect(&args.url, &joined, args.media).await?;
        }
    }
    use ripcord_client::protocol::{Empty, voice::VoiceLeave};
    client.request::<VoiceLeave>(Empty {}).await.ok();
    peer.close().await;
    println!("{}", json!({ "event": "left" }));
    Ok(())
}
