//! Spike 1, the native media path on macOS. See rust/docs/spike-desktop-media.md.
//!
//! desktop-media-spike [--identity ID] [--room R] [--url U] [--share 1440p30|1080p60]
//!   [--synthetic] [--no-mic] [--no-apm] [--no-agc] [--cycles N] [--headless] [--duration S] [--publish-raw] [--echo-bot [--echo-file WAV]]
//!   [--screenshot PNG AFTER_S] (needs --features screenshot) [--at X,Y] [--size W,H] [--float]
//!   [--animate] [--noise PCT] [--capture-window PID] [--bitrate BPS]

mod audio;
mod echo;
mod media;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, SharedString, Window, WindowBounds, WindowKind, WindowOptions, div,
    point, prelude::*, px, rgb, size, surface,
};
use livekit_api::access_token::{AccessToken, VideoGrants};
use media::{Cmd, P1080_60, P1440_30, Preset, Ui};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone)]
pub struct Args {
    pub identity: String,
    pub room: String,
    pub url: String,
    pub share: Option<Preset>,
    pub synthetic: bool,
    pub mic: bool,
    pub apm: bool,
    pub cycles: u32,
    pub headless: bool,
    pub duration: u64,
    pub echo_bot: bool,
    pub echo_file: Option<String>,
    pub publish_raw: bool,
    pub agc: bool,
    pub screenshot: Option<(String, u64)>,
    pub at: Option<(f32, f32)>,
    pub animate: bool,
    pub size: (f32, f32),
    pub float: bool,
    /// Percent of rows of each synthetic frame filled with noise, to load the encoder.
    pub noise: i32,
    /// Share the largest window of this process instead of the display.
    pub window_pid: i32,
    pub bitrate: Option<u64>,
}

fn parse_args() -> Args {
    let mut args = Args {
        identity: "desktop".into(),
        room: "spike".into(),
        url: "ws://127.0.0.1:7880".into(),
        share: None,
        synthetic: false,
        mic: true,
        apm: true,
        cycles: 0,
        headless: false,
        duration: 0,
        echo_bot: false,
        echo_file: None,
        publish_raw: false,
        agc: true,
        screenshot: None,
        at: None,
        animate: false,
        size: (1280., 820.),
        float: false,
        noise: 0,
        window_pid: 0,
        bitrate: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().expect("flag needs a value");
        match flag.as_str() {
            "--identity" => args.identity = value(),
            "--room" => args.room = value(),
            "--url" => args.url = value(),
            "--share" => {
                args.share = Some(match value().as_str() {
                    "1440p30" => P1440_30,
                    "1080p60" => P1080_60,
                    other => panic!("unknown preset {other}"),
                })
            }
            "--synthetic" => args.synthetic = true,
            "--no-mic" => args.mic = false,
            "--no-apm" => args.apm = false,
            "--cycles" => args.cycles = value().parse().unwrap(),
            "--headless" => args.headless = true,
            "--duration" => args.duration = value().parse().unwrap(),
            "--echo-bot" => args.echo_bot = true,
            "--echo-file" => args.echo_file = Some(value()),
            "--publish-raw" => args.publish_raw = true,
            "--no-agc" => args.agc = false,
            "--animate" => args.animate = true,
            "--float" => args.float = true,
            "--noise" => args.noise = value().parse().unwrap(),
            "--capture-window" => args.window_pid = value().parse().unwrap(),
            "--bitrate" => args.bitrate = Some(value().parse().unwrap()),
            "--size" => {
                let v = value();
                let (w, h) = v.split_once(',').expect("--size W,H");
                args.size = (w.parse().unwrap(), h.parse().unwrap());
            }
            "--at" => {
                let v = value();
                let (x, y) = v.split_once(',').expect("--at X,Y");
                args.at = Some((x.parse().unwrap(), y.parse().unwrap()));
            }
            "--screenshot" => args.screenshot = Some((value(), value().parse().unwrap())),
            other => panic!("unknown flag {other}"),
        }
    }
    args
}

/// Room options for every connection. livekit-server 1.14.0 rejects offers with more
/// than 256 ICE candidates, and the SDK's default single peer connection can exceed
/// that on hosts with several interfaces (see rust/spikes/livekit/RESULTS.md).
pub fn room_options() -> livekit::RoomOptions {
    let mut options = livekit::RoomOptions::default();
    options.single_peer_connection = false;
    options
}

/// A token for `livekit-server --dev` (key `devkey`, secret `secret`).
pub fn token(identity: &str, room: &str) -> String {
    AccessToken::with_api_key("devkey", "secret")
        .with_identity(identity)
        .with_grants(VideoGrants {
            room_join: true,
            room: room.into(),
            can_publish: true,
            can_subscribe: true,
            ..Default::default()
        })
        .to_jwt()
        .unwrap()
}

struct MediaView {
    ui: Arc<Ui>,
    cmds: UnboundedSender<Cmd>,
    title: SharedString,
    /// Redraw a moving box on every display refresh, as screen content for capture tests.
    animate: Option<Instant>,
}

impl MediaView {
    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        cmd: fn() -> Cmd,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(0x5865f2))
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _, _, _| {
                let _ = this.cmds.send(cmd());
            }))
    }
}

impl Render for MediaView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (frame, status, sharing) = {
            let state = self.ui.state.lock().unwrap();
            (
                state.frame.as_ref().map(|f| f.0.clone()),
                state.status.clone(),
                state.sharing,
            )
        };
        let sharing = match sharing {
            Some(preset) => format!("Sharing {}", preset.name),
            None => "Not sharing".into(),
        };
        let stage = match (frame, self.animate) {
            (Some(frame), _) => surface(frame).size_full().into_any_element(),
            (None, Some(started)) => {
                window.request_animation_frame();
                let x = (started.elapsed().as_secs_f32() * 700.0) % 1100.0;
                div()
                    .relative()
                    .size_full()
                    .child(
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(200.))
                            .size(px(160.))
                            .bg(rgb(0xffffff)),
                    )
                    .into_any_element()
            }
            (None, None) => div()
                .m_auto()
                .child("No remote screen share")
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1e1f22))
            .text_color(rgb(0xdbdee1))
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .child(self.title.clone())
                    .child(self.button("share-1440", "Share 1440p30", || Cmd::Share(P1440_30), cx))
                    .child(self.button("share-1080", "Share 1080p60", || Cmd::Share(P1080_60), cx))
                    .child(self.button("stop", "Stop sharing", || Cmd::Stop, cx))
                    .child(sharing),
            )
            .child(div().flex_1().flex().bg(rgb(0x000000)).child(stage))
            .child(
                div()
                    .p_2()
                    .flex()
                    .flex_col()
                    .font_family("Menlo")
                    .text_xs()
                    .children(status),
            )
    }
}

/// Draws a fresh frame first: with the display asleep or locked, GPUI never redraws
/// on its own, and render_to_image returns the last frame drawn.
#[cfg(feature = "screenshot")]
fn save_screenshot(window: &mut Window, cx: &mut App, path: &str) {
    window.draw(cx).clear(cx);
    match window
        .render_to_image()
        .and_then(|image| Ok(image.save(path)?))
    {
        Ok(()) => println!("SCREENSHOT {path}"),
        Err(error) => eprintln!("screenshot failed: {error:#}"),
    }
}

#[cfg(not(feature = "screenshot"))]
fn save_screenshot(_: &mut Window, _: &mut App, _: &str) {
    eprintln!("screenshot needs --features screenshot");
}

fn main() -> anyhow::Result<()> {
    let args = parse_args();
    let runtime = tokio::runtime::Runtime::new()?;
    if args.duration > 0 {
        let duration = Duration::from_secs(args.duration);
        runtime.spawn(async move {
            tokio::time::sleep(duration).await;
            std::process::exit(0);
        });
    }
    if args.echo_bot {
        return runtime.block_on(echo::run(args));
    }

    let ui = Arc::new(Ui {
        state: Default::default(),
        dirty: Default::default(),
    });
    let (cmds, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let media_ui = ui.clone();
    let media_args = args.clone();
    let media_cmds = cmds.clone();
    let media = runtime.spawn(async move {
        if let Err(error) = media::run(media_args, media_ui, media_cmds, cmd_rx).await {
            eprintln!("media: {error:#}");
            std::process::exit(1);
        }
    });
    if args.headless {
        let _cmds = cmds;
        return Ok(runtime.block_on(media)?);
    }

    gpui_platform::application().run(move |cx: &mut App| {
        let window_size = size(px(args.size.0), px(args.size.1));
        let bounds = match args.at {
            Some((x, y)) => Bounds::new(point(px(x), px(y)), window_size),
            None => Bounds::centered(None, window_size, cx),
        };
        let title: SharedString = format!("{} in {}", args.identity, args.room).into();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // Keeps a capture-test window on top, so it keeps drawing while other
                // windows sit over its position.
                kind: if args.float {
                    WindowKind::PopUp
                } else {
                    WindowKind::Normal
                },
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let poll_ui = ui.clone();
                    let mut screenshot = args.screenshot.clone();
                    let started = Instant::now();
                    cx.spawn_in(window, async move |this, cx| {
                        loop {
                            cx.background_executor()
                                .timer(Duration::from_millis(8))
                                .await;
                            if poll_ui.dirty.swap(false, Ordering::AcqRel)
                                && this.update(cx, |_, cx| cx.notify()).is_err()
                            {
                                break;
                            }
                            let due = |(_, after): &mut (String, u64)| {
                                started.elapsed().as_secs() >= *after
                            };
                            if let Some((path, _)) = screenshot.take_if(due) {
                                let _ = cx.update(|window, cx| save_screenshot(window, cx, &path));
                            }
                        }
                    })
                    .detach();
                    MediaView {
                        ui,
                        cmds,
                        title,
                        animate: args.animate.then(Instant::now),
                    }
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    drop(runtime);
    Ok(())
}
