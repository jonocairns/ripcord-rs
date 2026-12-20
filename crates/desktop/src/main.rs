// A release build on Windows is a GUI app, with no console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;
use ripcord_desktop::{app::RipcordApp, store};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    gpui_platform::application()
        .with_assets(ripcord_desktop::Assets)
        .run(|cx| {
            ripcord_desktop::init(cx);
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
