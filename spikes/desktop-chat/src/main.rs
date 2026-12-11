//! Spike 3: chat in GPUI. A channel list, a virtualised 10,000-message channel
//! with Markdown, custom emoji, mentions and image attachments, and a composer
//! with @mention and :emoji: completion. Fake data, no server.
//!
//! `RIPCORD_BENCH_SCROLL=<seconds>` waits that long, then scrolls the whole
//! channel up and back down one step per frame and prints frame timing, plus
//! RSS and footprint sampled every second while it scrolls.

#[cfg(feature = "selftest")]
mod selftest;

use std::{
    cell::RefCell,
    path::PathBuf,
    process::Command,
    rc::Rc,
    sync::mpsc::{RecvTimeoutError, channel},
    time::{Duration, Instant},
};

use anyhow::Result;
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ListOffset, ObjectFit, ParentElement as _, PlatformInput, Render, Role,
    ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Task, Window, WindowBounds, WindowOptions, canvas, div, hsla, img, point,
    prelude::FluentBuilder as _, px, size,
};
use gpui_component::{
    ActiveTheme as _, Root, Theme, ThemeMode, h_flex,
    input::{CompletionProvider, Editor, EditorState, InputEvent, Rope, RopeExt as _},
    message_scroller::{MessageScroller, MessageScrollerState},
    text::{
        MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, TextView,
        markdown_ast,
    },
    v_flex,
};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit, TextEdit,
};

const MEMBERS: &[&str] = &[
    "alice", "bob", "carol", "dmitri", "eiko", "farah", "guo", "hana", "ines", "jono",
];
const ME: usize = 9;
const EMOJI: &[&str] = &[
    "party", "rip", "cat", "fire", "thonk", "heart", "rocket", "pog",
];
const ATTACHMENTS: &[&str] = &["messaging.png", "screenshare.png", "settings.png"];
const CHANNELS: &[&str] = &[
    "general",
    "random",
    "dev",
    "design",
    "music",
    "games",
    "announcements",
    "help",
];
const GENERAL_MESSAGES: usize = 10_000;

fn emoji_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("assets/emoji/{name}.png"))
}

fn attachment_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../../docs/{name}"))
}

struct Message {
    author: usize,
    body: SharedString,
    attachment: Option<usize>,
    time: SharedString,
}

/// Deterministic fake history. Mentions and custom emoji use the Markdown
/// tokens `[@name](mention:name)` and `![:name:](emoji:name)`.
fn generate(count: usize, mut seed: u64) -> Vec<Message> {
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    (0..count)
        .map(|ix| {
            let mention = format!("[@{0}](mention:{0})", MEMBERS[next() % MEMBERS.len()]);
            let emoji = format!("![:{0}:](emoji:{0})", EMOJI[next() % EMOJI.len()]);
            let n = next() % 1000;
            let body = match next() % 10 {
                0 => format!("Has anyone tried the new build? {mention} said it was *much* faster {emoji}"),
                1 => format!("`cargo build --release` took **{n}s** on my machine {emoji}"),
                2 => format!("Things to check before the release:\n- voice reconnect\n- screen share audio\n- the `{n}` unread badge"),
                3 => format!("> quoting {mention}\n\nI ~~disagree~~ partly agree, see #{n}"),
                4 => format!("今日のミーティングは{}時からです。資料は共有フォルダにあります {emoji}", n % 24),
                5 => format!("我们明天再讨论这个问题吧，{mention} 你有空吗？"),
                6 => format!("```rust\nfn main() {{\n    println!(\"{n}\");\n}}\n```"),
                7 => format!("See [the docs](https://example.com/docs/{n}) for details, {mention}"),
                8 => "Long one: the server keeps a single writer on SQLite in WAL mode, so reads never block behind a send, and the gateway fans events out per connection in order. That is why reconnects take a fresh snapshot instead of replaying.".to_string(),
                _ => format!("lol {emoji}{emoji}"),
            };
            Message {
                author: next() % MEMBERS.len(),
                body: body.into(),
                attachment: (ix % 97 == 0).then(|| (ix / 97) % ATTACHMENTS.len()),
                time: format!("{:02}:{:02}", (ix / 60) % 24, ix % 60).into(),
            }
        })
        .collect()
}

struct EmojiPlugin;

impl MarkdownPlugin for EmojiPlugin {
    fn name(&self) -> &str {
        "emoji"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Image(image) = node else {
            return None;
        };
        let name = image.url.strip_prefix("emoji:")?;
        Some(MarkdownNode::new("emoji", name.to_string()).text(format!(":{name}:")))
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
        let name = node.data::<String>().map_or("", String::as_str);
        img(emoji_path(name)).size(px(20.))
    }
}

struct MentionPlugin;

impl MarkdownPlugin for MentionPlugin {
    fn name(&self) -> &str {
        "mention"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Link(link) = node else {
            return None;
        };
        let name = link.url.strip_prefix("mention:")?;
        Some(MarkdownNode::new("mention", name.to_string()).text(format!("@{name}")))
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .px_1()
            .rounded_sm()
            .bg(cx.theme().primary.opacity(0.25))
            .text_color(cx.theme().primary)
            .child(node.as_text().to_string())
    }
}

/// Completes `@member` and `:emoji:` at the cursor.
struct ChatCompletions;

impl CompletionProvider for ChatCompletions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let source = text.to_string();
        let before = &source[..offset];
        let mut items = Vec::new();
        if let Some(start) = before.rfind(['@', ':']) {
            let query = &before[start + 1..];
            let word_start =
                before[..start].is_empty() || before[..start].ends_with(char::is_whitespace);
            if word_start && query.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                let candidates: Vec<String> = if before[start..].starts_with('@') {
                    MEMBERS
                        .iter()
                        .filter(|m| m.starts_with(query))
                        .map(|m| format!("@{m} "))
                        .collect()
                } else if !query.is_empty() {
                    EMOJI
                        .iter()
                        .filter(|e| e.starts_with(query))
                        .map(|e| format!(":{e}: "))
                        .collect()
                } else {
                    Vec::new()
                };
                let range = lsp_types::Range {
                    start: text.offset_to_position(start),
                    end: text.offset_to_position(offset),
                };
                items = candidates
                    .into_iter()
                    .map(|new_text| CompletionItem {
                        label: new_text.trim_end().to_string(),
                        filter_text: Some(before[start..].to_string()),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text })),
                        ..Default::default()
                    })
                    .collect();
            }
        }
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _: usize, _: &str, _: &mut App) -> bool {
        true
    }
}

/// Turns typed `@name` and `:name:` into the stored Markdown tokens.
fn to_markdown(text: &str) -> String {
    let mut body = text.trim().to_string();
    for name in MEMBERS {
        body = body.replace(&format!("@{name}"), &format!("[@{name}](mention:{name})"));
    }
    for name in EMOJI {
        body = body.replace(&format!(":{name}:"), &format!("![:{name}:](emoji:{name})"));
    }
    body
}

#[derive(PartialEq)]
enum BenchPhase {
    Waiting,
    Up,
    Down,
    Done,
}

struct ScrollBench {
    phase: BenchPhase,
    phase_start: Instant,
    last_frame: Option<Instant>,
    intervals_ms: Vec<f64>,
    /// Render start to the end of paint, pushed by a canvas painted last.
    work_ms: Rc<RefCell<Vec<f64>>>,
    last_top: Option<ListOffset>,
    still_frames: usize,
    stop_sampler: Option<Box<dyn FnOnce()>>,
}

impl ScrollBench {
    fn report(&self, label: &str) {
        let secs = self.phase_start.elapsed().as_secs_f64();
        let frames = self.intervals_ms.len();
        println!(
            "BENCH {label}: frames={frames} secs={secs:.1} mean_fps={:.1}",
            frames as f64 / secs
        );
        println!("BENCH {label} interval: {}", stats(&self.intervals_ms));
        println!("BENCH {label} work: {}", stats(&self.work_ms.borrow()));
    }
}

fn stats(samples: &[f64]) -> String {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let Some(max) = sorted.last() else {
        return "no samples".into();
    };
    let pct = |p: f64| sorted[((sorted.len() - 1) as f64 * p) as usize];
    format!(
        "n={} p50={:.2}ms p95={:.2}ms p99={:.2}ms max={max:.2}ms over16.7ms={} over33.4ms={} over50ms={}",
        sorted.len(),
        pct(0.5),
        pct(0.95),
        pct(0.99),
        sorted.iter().filter(|ms| **ms > 16.7).count(),
        sorted.iter().filter(|ms| **ms > 33.4).count(),
        sorted.iter().filter(|ms| **ms > 50.).count(),
    )
}

/// RSS from `ps` and phys_footprint (what Activity Monitor shows) from
/// `footprint`, in MB.
fn rss_and_footprint_mb() -> (f64, f64) {
    let pid = std::process::id().to_string();
    let run = |cmd: &str, args: &[&str]| {
        let out = Command::new(cmd).args(args).output();
        String::from_utf8_lossy(&out.map(|o| o.stdout).unwrap_or_default()).into_owned()
    };
    let rss_kb: f64 = run("ps", &["-o", "rss=", "-p", &pid])
        .trim()
        .parse()
        .unwrap_or(0.);
    let footprint = run("footprint", &["-p", &pid])
        .split("Footprint: ")
        .nth(1)
        .and_then(|rest| {
            let mut words = rest.split_whitespace();
            let n: f64 = words.next()?.parse().ok()?;
            Some(match words.next()? {
                "KB" => n / 1024.,
                "GB" => n * 1024.,
                _ => n,
            })
        })
        .unwrap_or(0.);
    (rss_kb / 1024., footprint)
}

/// Prints RSS and footprint about once a second from a background thread
/// until the returned function runs, which then prints the peaks.
fn sample_memory(label: &'static str) -> Box<dyn FnOnce()> {
    let (stop, stopped) = channel::<()>();
    let start = Instant::now();
    let thread = std::thread::spawn(move || {
        let (mut peak_rss, mut peak_footprint) = (0f64, 0f64);
        loop {
            let (rss, footprint) = rss_and_footprint_mb();
            peak_rss = peak_rss.max(rss);
            peak_footprint = peak_footprint.max(footprint);
            println!(
                "MEM {label} t={:.0}s rss={rss:.0}MB footprint={footprint:.0}MB",
                start.elapsed().as_secs_f64()
            );
            if stopped.recv_timeout(Duration::from_secs(1)) != Err(RecvTimeoutError::Timeout) {
                break;
            }
        }
        println!("MEM {label} peak rss={peak_rss:.0}MB footprint={peak_footprint:.0}MB");
    });
    Box::new(move || {
        drop(stop);
        thread.join().expect("memory sampler");
    })
}

struct ChatApp {
    active: usize,
    channels: Vec<Vec<Message>>,
    scroller: Entity<MessageScrollerState>,
    composer: Entity<EditorState>,
    markdown: MarkdownExtensions,
    bench: Option<ScrollBench>,
    _subscription: gpui::Subscription,
}

impl ChatApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let channels: Vec<Vec<Message>> = CHANNELS
            .iter()
            .enumerate()
            .map(|(ix, _)| {
                generate(
                    if ix == 0 { GENERAL_MESSAGES } else { 40 },
                    0x9E37_79B9 + ix as u64,
                )
            })
            .collect();
        let scroller = cx.new(|cx| MessageScrollerState::new(channels[0].len(), cx));
        let composer = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(false)
                .soft_wrap(true)
                .submit_on_enter(true)
                .placeholder("Message #general")
        });
        composer.update(cx, |state, _| {
            state.lsp_mut().completion_provider = Some(Rc::new(ChatCompletions));
        });
        let _subscription = cx.subscribe_in(
            &composer,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => eprintln!("COMPOSER {:?}", state.read(cx).value().as_str()),
                InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                _ => {}
            },
        );

        let bench = std::env::var("RIPCORD_BENCH_SCROLL").ok().map(|delay| {
            let delay = Duration::from_secs(delay.parse().unwrap_or(10));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                this.update(cx, |this, cx| {
                    if let Some(bench) = &mut this.bench {
                        bench.phase = BenchPhase::Up;
                        bench.phase_start = Instant::now();
                        bench.stop_sampler = Some(sample_memory("scroll"));
                    }
                    cx.notify();
                })
            })
            .detach();
            ScrollBench {
                phase: BenchPhase::Waiting,
                phase_start: Instant::now(),
                last_frame: None,
                intervals_ms: Vec::new(),
                work_ms: Rc::default(),
                last_top: None,
                still_frames: 0,
                stop_sampler: None,
            }
        });
        #[cfg(feature = "selftest")]
        if let Ok(dir) = std::env::var("RIPCORD_SELFTEST") {
            selftest::start(dir.into(), window, cx);
        } else if std::env::var("RIPCORD_SELFTEST_BENCH").is_ok() {
            selftest::bench(window, cx);
        }

        Self {
            active: 0,
            channels,
            scroller,
            composer,
            markdown: MarkdownExtensions::default()
                .plugin(EmojiPlugin)
                .plugin(MentionPlugin)
                .parser_revision(1),
            bench,
            _subscription,
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value();
        if text.trim().is_empty() {
            return;
        }
        let body = to_markdown(&text);
        eprintln!("SENT {body:?}");
        self.channels[self.active].push(Message {
            author: ME,
            body: body.into(),
            attachment: None,
            time: "now".into(),
        });
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.scroller.update(cx, |state, cx| {
            state.append(1, cx);
            state.scroll_to_end(cx);
        });
    }

    fn select_channel(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = ix;
        let count = self.channels[ix].len();
        self.scroller.update(cx, |state, cx| state.reset(count, cx));
        self.composer.update(cx, |state, cx| {
            state.set_placeholder(format!("Message #{}", CHANNELS[ix]), window, cx)
        });
        cx.notify();
    }

    /// One scroll step per frame, recording the time between frames.
    fn drive_bench(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Rc<RefCell<Vec<f64>>>> {
        let top = self.scroller.read(cx).logical_scroll_top();
        let bench = self.bench.as_mut()?;
        if matches!(bench.phase, BenchPhase::Waiting | BenchPhase::Done) {
            return None;
        }
        let now = Instant::now();
        if let Some(last) = bench.last_frame {
            bench.intervals_ms.push((now - last).as_secs_f64() * 1000.);
        }
        bench.last_frame = Some(now);
        bench.still_frames = if bench.last_top == Some(top) {
            bench.still_frames + 1
        } else {
            0
        };
        bench.last_top = Some(top);
        if bench.still_frames >= 10 {
            let (label, next) = if bench.phase == BenchPhase::Up {
                ("up", BenchPhase::Down)
            } else {
                ("down", BenchPhase::Done)
            };
            bench.report(label);
            bench.phase = next;
            bench.phase_start = now;
            bench.last_frame = None;
            bench.intervals_ms.clear();
            bench.work_ms.borrow_mut().clear();
            bench.still_frames = 0;
            if bench.phase == BenchPhase::Done {
                if let Some(stop) = bench.stop_sampler.take() {
                    stop();
                }
                println!("BENCH DONE");
                return None;
            }
        }
        let dy = if bench.phase == BenchPhase::Up {
            60.
        } else {
            -60.
        };
        window.on_next_frame(move |window, cx| {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: point(px(700.), px(300.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                    ..Default::default()
                }),
                cx,
            );
        });
        window.request_animation_frame();
        Some(bench.work_ms.clone())
    }

    fn render_message(&self, ix: usize, cx: &App) -> impl IntoElement {
        let message = &self.channels[self.active][ix];
        let name = MEMBERS[message.author];
        let color = hsla(message.author as f32 / MEMBERS.len() as f32, 0.55, 0.55, 1.);
        h_flex()
            .id(("message", ix))
            .role(Role::ListItem)
            // Plain divs are not exposed, so the author and time need a label.
            .aria_label(format!("{name}, {}", message.time))
            .items_start()
            .gap_3()
            .px_4()
            .py_1p5()
            .child(avatar(name, color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(message.time.clone()),
                            ),
                    )
                    .child(
                        TextView::markdown(("body", ix), message.body.clone())
                            .markdown_extensions(self.markdown.clone()),
                    )
                    .when_some(message.attachment, |row, attachment| {
                        let file = ATTACHMENTS[attachment];
                        row.child(
                            img(attachment_path(file))
                                .id(("attachment", ix))
                                .role(Role::Image)
                                .aria_label(file)
                                .mt_1()
                                .w(px(360.))
                                .h(px(200.))
                                .rounded_md()
                                .object_fit(ObjectFit::Cover),
                        )
                    }),
            )
    }
}

fn avatar(name: &str, color: Hsla) -> impl IntoElement {
    div()
        .flex_none()
        .size(px(36.))
        .rounded_full()
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .text_color(gpui::white())
        .font_weight(FontWeight::BOLD)
        .child(name[..1].to_uppercase())
}

impl Render for ChatApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame_start = Instant::now();
        let work_sink = self.drive_bench(window, cx);
        let theme = cx.theme();
        let this = cx.entity().downgrade();
        let channel_list = v_flex()
            .id("channels")
            .role(Role::List)
            .aria_label("Channels")
            .gap_0p5()
            .children(CHANNELS.iter().enumerate().map(|(ix, name)| {
                div()
                    .id(("channel", ix))
                    .role(Role::ListItem)
                    .aria_label(format!("#{name}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(if ix == self.active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .when(ix == self.active, |el| el.bg(theme.accent))
                    .hover(|el| el.bg(theme.accent.opacity(0.5)))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.select_channel(ix, window, cx)),
                    )
                    .child(format!("# {name}"))
            }));

        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w(px(220.))
                    .h_full()
                    .p_2()
                    .gap_2()
                    .bg(theme.sidebar)
                    .border_r_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .font_weight(FontWeight::BOLD)
                            .child("Ripcord"),
                    )
                    .child(channel_list),
            )
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .border_b_1()
                            .border_color(theme.border)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("# {}", CHANNELS[self.active])),
                    )
                    .child(
                        MessageScroller::new(
                            "messages",
                            self.scroller.clone(),
                            move |ix, _, cx| {
                                this.upgrade()
                                    .map(|this| {
                                        this.read(cx).render_message(ix, cx).into_any_element()
                                    })
                                    .unwrap_or_else(|| div().into_any_element())
                            },
                        )
                        .flex_1(),
                    )
                    .child(
                        div().p_3().child(
                            Editor::new(&self.composer)
                                .aria_label("Message composer")
                                .h(px(72.)),
                        ),
                    ),
            )
            .when_some(work_sink, |root, sink| {
                root.child(canvas(
                    |_, _, _| {},
                    move |_, _, _, _| {
                        sink.borrow_mut()
                            .push(frame_start.elapsed().as_secs_f64() * 1000.);
                    },
                ))
            })
    }
}

fn main() {
    gpui_platform::application().run(|cx| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Ripcord chat spike");
                let view = cx.new(|cx| ChatApp::new(window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach();
        cx.activate(true);
    });
}
