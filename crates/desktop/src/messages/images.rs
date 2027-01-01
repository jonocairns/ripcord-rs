//! Full-size originals live only as long as their dialog, outside the thumbnail cache.
use super::*;
use crate::widgets::MenuAction;
use gpui::App;
use gpui_component::{
    menu::{ContextMenuExt as _, PopupMenu},
    notification::Notification,
    scroll::ScrollableElement as _,
};
use image::{DynamicImage, ImageDecoder as _, ImageReader};

#[cfg(windows)]
use crate::windows_clipboard;

#[derive(Clone)]
pub(super) struct Attachment {
    file: FileRef,
    generation: u64,
    list: WeakEntity<MessageList>,
}

impl Attachment {
    pub(super) fn new(file: &FileRef, generation: u64, list: WeakEntity<MessageList>) -> Self {
        Self {
            file: file.clone(),
            generation,
            list,
        }
    }

    // A reload can revoke access even if the old rows are still on screen.
    // Removal can also arrive as an edit, without a reload or a message deletion.
    fn current(&self, cx: &App) -> Option<Entity<MessageList>> {
        self.list.upgrade().filter(|list| {
            let list = list.read(cx);
            list.generation == self.generation
                && !*list.media_closed.borrow()
                && list.messages.iter().any(|m| m.files.contains(&self.file))
        })
    }

    pub(super) fn save_as(&self, window: &mut Window, cx: &mut App) {
        let Some(list) = self.current(cx) else {
            return;
        };
        // Cancel an image transfer if the source disappears, including while
        // the file picker is open. Ordinary file downloads survive navigation.
        let (cancel, mut revoked) = tokio::sync::watch::channel(());
        let access = self.file.mime_type.starts_with("image/").then(|| {
            let attachment = self.clone();
            cx.observe(&list, move |_, cx| {
                if attachment.current(cx).is_none() {
                    cancel.send_replace(());
                }
            })
        });
        let list = list.read(cx);
        let (client, url) = (list.client.clone(), list.url(&self.file));
        let name = self.file.original_name.replace(['/', '\\', ':'], "_");
        let path = cx.prompt_for_new_path(&std::env::home_dir().unwrap_or_default(), Some(&name));
        window
            .spawn(cx, async move |cx| {
                let saved = match path.await {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(path))) => {
                        let image = access.is_some();
                        let Ok(task) = cx.update(|_, cx| {
                            net::spawn(cx, async move {
                                tokio::select! {
                                    biased;
                                    _ = revoked.changed(), if image => None,
                                    result = save_file(client, url, path) => Some(result.is_ok()),
                                }
                            })
                        }) else {
                            return;
                        };
                        task.await
                    }
                    _ => Some(false),
                };
                drop(access);
                let _ = cx.update(|window, cx| {
                    let notice = match saved {
                        Some(true) => Notification::success("File saved"),
                        Some(false) => Notification::error(
                            "Could not save the file. Try another location or try again.",
                        ),
                        None => Notification::warning(
                            "Save interrupted. Return to the message to try again.",
                        ),
                    };
                    window.push_notification(notice, cx);
                });
            })
            .detach();
    }

    fn fetch<T: Send + 'static, F: FnOnce(DynamicImage) -> T + Send + 'static>(
        &self,
        cx: &App,
        convert: F,
    ) -> Option<impl Future<Output = anyhow::Result<T>> + use<T, F>> {
        let list = self.current(cx)?;
        let list = list.read(cx);
        Some(net::spawn(
            cx,
            load_image(list.client.clone(), list.url(&self.file), convert),
        ))
    }

    fn copy(&self, window: &mut Window, cx: &mut App) {
        let Some(fetch) = self.fetch(cx, prepare_copy) else {
            return;
        };
        let clipboard = cx.default_global::<ImageClipboard>();
        clipboard.request += 1;
        let request = clipboard.request;
        let attachment = self.clone();
        window
            .spawn(cx, async move |cx| {
                let prepared = fetch.await.and_then(|result| result);
                let _ = cx.update(|window, cx| {
                    // Encoding may outlive the message or a newer copy. Do not yield
                    // between this check and handing the PNG to the clipboard.
                    if cx.global::<ImageClipboard>().request != request
                        || attachment.current(cx).is_none()
                    {
                        return;
                    }
                    let notice = match prepared.and_then(|publish| publish(window, cx)) {
                        Ok(()) => Notification::success("Image copied"),
                        Err(_) => Notification::error(
                            "Could not copy the image. Try again or save it instead.",
                        ),
                    };
                    window.push_notification(notice, cx);
                });
            })
            .detach();
    }

    fn menu(&self, menu: PopupMenu) -> PopupMenu {
        let save = self.clone();
        let copy = self.clone();
        menu.item(
            widgets::menu_action("Save as…", MenuAction::Plain, true)
                .on_click(move |_, window, cx| save.save_as(window, cx)),
        )
        .item(
            widgets::menu_action("Copy image", MenuAction::Plain, true)
                .on_click(move |_, window, cx| copy.copy(window, cx)),
        )
    }

    pub(super) fn thumbnail(
        self,
        url: String,
        ratio: f32,
        colors: &Palette,
    ) -> impl IntoElement + use<> {
        let id = self.file.id;
        let open = self.clone();
        let focus = colors.focus;
        let raised = colors.raised;
        let secondary = colors.secondary;
        div()
            .id(("open-image", id as u64))
            .role(gpui::Role::Button)
            .aria_label(format!("Open {}", self.file.original_name))
            .w_full()
            .aspect_ratio(ratio)
            .tab_index(0)
            .cursor_pointer()
            .rounded(radius::CONTROL)
            .focus_visible(move |el| el.border_2().border_color(focus))
            .on_click(move |_, window, cx| open.open(window, cx))
            .child(
                img(format!("attachment:{url}"))
                    .id(("file", id as u64))
                    .absolute()
                    .inset_0()
                    .size_full()
                    .debug_selector(move || format!("thumbnail-{id}"))
                    .rounded(radius::CONTROL)
                    .object_fit(ObjectFit::Contain)
                    .with_fallback(move || {
                        h_flex()
                            .size_full()
                            .justify_center()
                            .bg(raised)
                            .text_color(secondary)
                            .type_role(Role::Label)
                            .child("Could not load image. Click to retry.")
                            .into_any_element()
                    }),
            )
            .context_menu(move |menu, _, _| self.menu(menu))
    }

    fn open(&self, window: &mut Window, cx: &mut App) {
        let Some(list) = self.current(cx) else {
            return;
        };
        let viewer = cx.new(|cx| {
            cx.on_release(|viewer: &mut Viewer, cx| viewer.clear(cx))
                .detach();
            Viewer {
                attachment: self.clone(),
                image: None,
                actual_size: false,
            }
        });
        let content = viewer.clone();
        let id = crate::app::open_dialog(window, cx, move |dialog, window, cx| {
            let size = window.viewport_size();
            dialog
                .centered()
                .w(size.width - ui_px(48., cx))
                .h(size.height - ui_px(72., cx))
                .bg(palette(cx).raised)
                .p(space::MD)
                .content({
                    let content = content.clone();
                    move |body, _, _| body.min_h_0().child(content.clone())
                })
        });
        viewer.update(cx, |viewer, cx| {
            cx.observe_in(&list, window, move |viewer, _, window, cx| {
                if viewer.attachment.current(cx).is_none() {
                    viewer.clear(cx);
                    cx.notify();
                    window.close_dialog_by_id(id, cx);
                }
            })
            .detach();
            viewer.load(cx);
        });
    }
}

#[derive(Default)]
struct ImageClipboard {
    request: u64,
    // X11 requests the bytes on paste, even after the viewer is closed.
    #[cfg(target_os = "linux")]
    owner: Option<x11_clipboard::Clipboard>,
}
impl gpui::Global for ImageClipboard {}

fn prepare_copy(
    image: DynamicImage,
) -> anyhow::Result<impl FnOnce(&mut Window, &mut App) -> anyhow::Result<()>> {
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png)?;
    let bytes = png.into_inner();
    #[cfg(windows)]
    {
        windows_clipboard::prepare(image, bytes)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes);
        Ok(move |_: &mut Window, cx: &mut App| {
            cx.write_to_clipboard(image.into());
            Ok(())
        })
    }
    #[cfg(target_os = "linux")]
    {
        use wl_clipboard_rs::copy::{MimeType, Options, Source};
        // Fall back to XWayland if the compositor lacks data-control.
        let x11 = if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && wl_clipboard_rs::utils::is_primary_selection_supported().is_ok()
        {
            None
        } else {
            let owner = x11_clipboard::Clipboard::new()?;
            let png = owner.setter.get_atom("image/png")?;
            Some((owner, png))
        };
        Ok(move |_: &mut Window, cx: &mut App| {
            if let Some((owner, png)) = x11 {
                owner.store(owner.setter.atoms.clipboard, png, bytes)?;
                cx.global_mut::<ImageClipboard>().owner = Some(owner);
            } else {
                Options::new().copy(
                    Source::Bytes(bytes.into()),
                    MimeType::Specific("image/png".into()),
                )?;
            }
            Ok(())
        })
    }
}

async fn load_image<T: Send + 'static>(
    client: Arc<Client>,
    url: String,
    convert: impl FnOnce(DynamicImage) -> T + Send + 'static,
) -> anyhow::Result<T> {
    let bytes = tokio::time::timeout(Duration::from_secs(60), async {
        Ok::<_, anyhow::Error>(client.download(&url).await?.bytes().await?)
    })
    .await??;
    tokio::task::spawn_blocking(move || {
        let mut decoder = ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()?
            .into_decoder()?;
        let (width, height) = decoder.dimensions();
        anyhow::ensure!(
            u64::from(width) * u64::from(height) <= 50_000_000,
            "image too large"
        );
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Ok(convert(image))
    })
    .await?
}

struct Viewer {
    attachment: Attachment,
    image: Option<Result<Arc<RenderImage>, &'static str>>,
    actual_size: bool,
}

impl Viewer {
    fn clear(&mut self, cx: &mut App) {
        if let Some(Ok(image)) = self.image.take() {
            cx.drop_image(image, None);
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(fetch) = self.attachment.fetch(cx, render_image) else {
            return;
        };
        self.image = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |viewer, cx| {
                if viewer.attachment.current(cx).is_some() {
                    viewer.image = Some(
                        result
                            .map(Arc::new)
                            .map_err(|_| "Could not load this image."),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl gpui::Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let header = h_flex().flex_none().gap(space::MD).pr(ui(36.)).child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .type_role(Role::Title)
                .text_color(colors.heading)
                .child(self.attachment.file.original_name.clone()),
        );
        let stage = div()
            .id("image-stage")
            .flex_1()
            .min_h_0()
            .w_full()
            .rounded(radius::CONTROL)
            .bg(colors.stage)
            .overflow_hidden();
        let (header, stage) = match &self.image {
            Some(Ok(image)) => {
                let size = image.size(0);
                let header = header
                    .child(
                        div()
                            .type_role(Role::Caption)
                            .text_color(colors.secondary)
                            .child(format!("{} × {}", size.width.0, size.height.0)),
                    )
                    .child(
                        widgets::button("image-zoom")
                            .small()
                            .debug_selector(|| "image-zoom".into())
                            .label(if self.actual_size {
                                "Fit"
                            } else {
                                "Actual size"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.actual_size = !this.actual_size;
                                cx.notify();
                            })),
                    );
                // A long screenshot can fit our pixel budget but exceed this GPU's
                // texture dimensions. GPUI's img only logs a failed allocation.
                let viewer = cx.weak_entity();
                let image = image.clone();
                let picture = div()
                    .id("original-image")
                    .role(gpui::Role::Image)
                    .aria_label(self.attachment.file.original_name.clone())
                    .debug_selector(|| "original-image".into())
                    .child(gpui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            let fitted = ObjectFit::Contain.get_bounds(bounds, size);
                            if window.paint_image(bounds, fitted, Default::default(), image, 0, false).is_err() {
                                cx.defer(move |cx| {
                                    let _ = viewer.update(cx, |viewer, cx| {
                                        viewer.clear(cx);
                                        viewer.image = Some(Err("Cannot display this image here. Save it to open in another app."));
                                        cx.notify();
                                    });
                                });
                            }
                        },
                    ).size_full());
                let content = if self.actual_size {
                    let natural = size.map(|n| px(n.0 as f32 / window.scale_factor()));
                    div()
                        .size_full()
                        .child(
                            div()
                                .min_w_full()
                                .min_h_full()
                                .w(natural.width)
                                .h(natural.height)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(picture.w(natural.width).h(natural.height)),
                        )
                        .overflow_scrollbar()
                        .into_any_element()
                } else {
                    picture.size_full().into_any_element()
                };
                (header, stage.child(content))
            }
            _ => {
                let stage = stage
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(space::MD)
                    .text_color(colors.body)
                    .type_role(Role::Label);
                let stage = if let Some(Err(message)) = self.image {
                    stage.child(message).child(
                        h_flex()
                            .gap(space::SM)
                            .child(
                                widgets::button("retry-image")
                                    .debug_selector(|| "retry-image".into())
                                    .label("Retry")
                                    .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                            )
                            .child(widgets::button("save-image").label("Save as…").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.attachment.save_as(window, cx)
                                }),
                            )),
                    )
                } else {
                    stage.child("Loading image…")
                };
                (header, stage)
            }
        };
        let attachment = self.attachment.clone();
        v_flex()
            .size_full()
            .gap(space::MD)
            .child(header)
            .child(stage.context_menu(move |menu, _, _| attachment.menu(menu)))
    }
}
