// A release build on Windows is a GUI app, with no console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;
use ripcord_desktop::{app::RipcordApp, store};
use tracing::field::{Field, Visit};
use tracing_subscriber::{EnvFilter, field::RecordFields, filter::Targets, fmt, prelude::*};

// Keep the numeric media measurements, never device labels, track IDs or errors.
struct ConsoleFields;

impl<'a> fmt::FormatFields<'a> for ConsoleFields {
    fn format_fields<R: RecordFields>(
        &self,
        writer: fmt::format::Writer<'a>,
        fields: R,
    ) -> std::fmt::Result {
        let mut visitor = ConsoleVisitor {
            writer,
            result: Ok(()),
        };
        fields.record(&mut visitor);
        visitor.result
    }
}

struct ConsoleVisitor<'a> {
    writer: fmt::format::Writer<'a>,
    result: std::fmt::Result,
}

impl Visit for ConsoleVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.result = self.result.and_then(|_| match field.name() {
            "message" => write!(self.writer, "{value:?}"),
            "code" => write!(self.writer, " code={value:?}"),
            _ => Ok(()),
        });
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.number(field, &value);
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.number(field, &value);
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.number(field, &value);
    }
}

impl ConsoleVisitor<'_> {
    fn number(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "fps" | "width" | "height" | "freezes" | "lost" | "source" | "encoded" | "sent"
            | "adapter_drops" | "target_kbps" | "rss_mb" | "footprint_mb" | "participants" => {
                self.result = self
                    .result
                    .and_then(|_| write!(self.writer, " {field}={value:?}"));
            }
            _ => self.record_debug(field, value),
        }
    }
}

fn diagnostics(
    writer: impl for<'a> fmt::MakeWriter<'a> + Send + Sync + 'static,
    filter: EnvFilter,
) -> impl tracing::Subscriber + Send + Sync {
    tracing_subscriber::registry()
        .with(
            Targets::new()
                .with_target("ripcord_client", tracing::Level::TRACE)
                .with_target("ripcord_desktop", tracing::Level::TRACE),
        )
        .with(filter)
        .with(fmt::layer().with_writer(writer).fmt_fields(ConsoleFields))
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        if let Some(at) = info.location() {
            let file = at.file().rsplit(['/', '\\']).next().unwrap_or_default();
            eprintln!("desktop: panic at {file}:{}", at.line());
        } else {
            eprintln!("desktop: panic");
        }
    }));
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    diagnostics(std::io::stdout, filter).init();
    gpui_platform::application()
        .with_assets(ripcord_desktop::Assets)
        .run(|cx| {
            ripcord_desktop::init(cx);
            #[cfg(windows)]
            ripcord_desktop::app::start_updates(cx);
            #[cfg(windows)]
            gpui_component::Theme::update(cx, |theme| {
                theme.sheet.margin_top = ripcord_desktop::app::CAPTION_HEIGHT;
            });
            let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(640.), px(480.))),
                    // Matches the .desktop file, so Wayland shows the icon.
                    app_id: Some(
                        if cfg!(feature = "preview") {
                            "io.github.jonocairns.ripcord.preview.desktop"
                        } else {
                            "com.ripcord.desktop"
                        }
                        .into(),
                    ),
                    ..if cfg!(windows) {
                        gpui_component::TitleBar::window_options()
                    } else {
                        WindowOptions::default()
                    }
                },
                |window, cx| {
                    window.set_window_title(store::APP_NAME);
                    let view = cx.new(|cx| RipcordApp::new(store::default_dir(), window, cx));
                    #[cfg(windows)]
                    let view = cx.new(|_| ripcord_desktop::app::WindowsFrame(view));
                    cx.new(|cx| Root::new(view, window, cx))
                },
            )
            .detach();
            cx.activate(true);
        });
}

#[test]
fn desktop_output_omits_errors_devices_and_sdk_logs() {
    let path = std::env::temp_dir().join(format!("rc-console-{}.log", std::process::id()));
    let subscriber = diagnostics(
        std::fs::File::create(&path).unwrap(),
        "info,ripcord_desktop::stats=debug".into(),
    );
    tracing::subscriber::with_default(subscriber, || {
        tracing::error!(target: "livekit", "rc-canary-token");
        tracing::debug!(target: "ripcord_desktop::stats", fps = 59.5, lost = -1i64, width = 1920u32,
            sid = "rc-canary-track", source = "rc-canary-source", user_id = 987654, "receiving");
        tracing::error!(
            error = "https://rc-canary-url",
            input = "rc-canary-device",
            code = 403,
            "loading messages"
        );
    });
    let output = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(output.contains("loading messages") && output.contains("403"));
    assert!(
        output.contains("fps=59.5") && output.contains("width=1920") && output.contains("lost=-1")
    );
    assert!(!output.contains("rc-canary") && !output.contains("user_id="));
}
