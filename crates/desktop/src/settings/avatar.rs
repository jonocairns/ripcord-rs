//! The editor and the PNG export share a square in oriented source pixels.
use super::*;
use crate::{chat::upload_bytes, connect::describe, messages::render_image, ui_px};
use gpui::{Bounds, Corners, MouseButton, Pixels, Point, RenderImage, canvas, point, size};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use image::{
    DynamicImage, GenericImageView as _, ImageDecoder as _, ImageFormat, ImageReader,
    imageops::{self, FilterType},
};
use std::{io::Cursor, path::PathBuf};

const MAX_BYTES: usize = 20 * 1024 * 1024;
const MAX_ZOOM: f32 = 400.;

/// Keep only the current source, in memory for this sign-in. The server and
/// other devices should never receive the parts of a photo the user cut out.
#[derive(Clone)]
pub(crate) struct Original {
    file_name: String,
    bytes: Arc<Vec<u8>>,
    crop: Crop,
}

impl Original {
    pub(crate) fn matches(&self, state: &State) -> bool {
        state
            .my_member()
            .and_then(|m| m.avatar.as_ref())
            .is_some_and(|file| file.name == self.file_name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Crop {
    base_side: u32,
    zoom: f32,
    center: Point<f32>,
}

impl Crop {
    fn centered(image: &DynamicImage, base_side: u32) -> Self {
        Self {
            base_side,
            zoom: 100.,
            center: point(image.width() as f32 / 2., image.height() as f32 / 2.),
        }
    }

    fn side(self) -> u32 {
        ((self.base_side as f32 * 100. / self.zoom).round() as u32).max(1)
    }

    fn clamp(&mut self, image: &DynamicImage) {
        let r = self.side() as f32 / 2.;
        self.center.x = self.center.x.clamp(r, image.width() as f32 - r);
        self.center.y = self.center.y.clamp(r, image.height() as f32 - r);
    }

    fn square(self) -> (u32, u32, u32) {
        let side = self.side();
        let start = |c: f32| (c - side as f32 / 2.).round() as u32;
        (start(self.center.x), start(self.center.y), side)
    }

    fn png(self, image: &DynamicImage) -> image::ImageResult<Vec<u8>> {
        let (x, y, side) = self.square();
        let output = image
            .crop_imm(x, y, side, side)
            .resize_exact(512, 512, FilterType::Lanczos3);
        let mut bytes = Cursor::new(Vec::new());
        output.write_to(&mut bytes, ImageFormat::Png)?;
        Ok(bytes.into_inner())
    }
}

struct Photo {
    bytes: Arc<Vec<u8>>,
    image: Arc<DynamicImage>,
    preview: Arc<RenderImage>,
    initial: Crop,
    crop: Crop,
}

// Give cutouts room to move at 100% without exposing a hard edge on photos.
fn has_clear_edges(image: &DynamicImage) -> bool {
    let (w, h) = image.dimensions();
    let clear = |x, y| image.get_pixel(x, y)[3] == 0;
    image.color().has_alpha()
        && (0..w).all(|x| clear(x, 0) && clear(x, h - 1))
        && (0..h).all(|y| clear(0, y) && clear(w - 1, y))
}

enum Source {
    File(PathBuf),
    Original(Original),
    Published { origin: String, url: String },
}

impl Source {
    async fn load(self) -> anyhow::Result<Photo> {
        let too_large = "Choose an image smaller than 20 MB.";
        let (bytes, crop) = match self {
            Self::Original(original) => (original.bytes, Some(original.crop)),
            Self::File(path) => {
                anyhow::ensure!(
                    tokio::fs::metadata(&path).await?.len() <= MAX_BYTES as u64,
                    too_large
                );
                (Arc::new(tokio::fs::read(path).await?), None)
            }
            Self::Published { origin, url } => {
                let bytes = tokio::time::timeout(std::time::Duration::from_secs(20), async {
                    let mut response = ripcord_client::Auth::new(&origin)
                        .download(&url)
                        .await
                        .map_err(|_| anyhow::anyhow!("Could not load your current avatar."))?;
                    let mut bytes = Vec::new();
                    while let Some(chunk) = response.chunk().await? {
                        anyhow::ensure!(bytes.len() + chunk.len() <= MAX_BYTES, too_large);
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok::<_, anyhow::Error>(bytes)
                })
                .await??;
                (Arc::new(bytes), None)
            }
        };
        tokio::task::spawn_blocking(move || {
            let mut decoder = ImageReader::new(Cursor::new(bytes.as_slice()))
                .with_guessed_format()?
                .into_decoder()
                .map_err(|_| anyhow::anyhow!("Choose a PNG, JPEG, WebP or GIF image."))?;
            let (w, h) = decoder.dimensions();
            anyhow::ensure!(
                u64::from(w) * u64::from(h) <= 50_000_000,
                "Choose a photo up to 50 megapixels."
            );
            let orientation = decoder.orientation()?;
            let mut image = DynamicImage::from_decoder(decoder)?;
            image.apply_orientation(orientation);
            let base_side = image.width().min(image.height());
            if has_clear_edges(&image) {
                let pad = base_side / 4;
                let mut canvas =
                    DynamicImage::new_rgba8(image.width() + pad * 2, image.height() + pad * 2);
                imageops::replace(&mut canvas, &image, pad.into(), pad.into());
                image = canvas;
            }
            let initial = Crop::centered(&image, base_side);
            let preview = if image.width().max(image.height()) > 1024 {
                image.thumbnail(1024, 1024)
            } else {
                image.clone()
            };
            Ok(Photo {
                initial,
                crop: crop.unwrap_or(initial),
                bytes,
                image: Arc::new(image),
                preview: Arc::new(render_image(preview)),
            })
        })
        .await?
    }
}

impl SettingsView {
    pub(super) fn edit_avatar(
        &self,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = if let Some(path) = path {
            Source::File(path)
        } else if let Some(chat) = self.chat.upgrade()
            && let Some(original) = &chat.read(cx).avatar_source
            && original.matches(&self.state)
        {
            Source::Original(original.clone())
        } else if let Some(file) = self.state.my_member().and_then(|m| m.avatar.as_ref()) {
            Source::Published {
                origin: self.origin.clone(),
                url: self.file_url(file),
            }
        } else {
            return;
        };
        let editor = cx.new(|cx| Editor::new(self, source, window, cx));
        crate::app::open_dialog(window, cx, move |dialog, _, cx| {
            dialog
                .centered()
                .w(ui_px(400., cx))
                .title("Edit avatar")
                .overlay_closable(false)
                .close_button(false)
                .on_ok(|_, _, _| false)
                .keyboard(!editor.read(cx).saving)
                .child(editor.clone())
        });
    }
}

struct Editor {
    chat: WeakEntity<ChatView>,
    client: Arc<Client>,
    origin: String,
    photo: Option<Photo>,
    slider: Entity<SliderState>,
    drag_start: Point<Pixels>,
    saving: bool,
    error: Option<String>,
}

impl Editor {
    fn new(
        settings: &SettingsView,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let slider = cx.new(|_| {
            SliderState::new()
                .min(100.)
                .max(MAX_ZOOM)
                .step(1.)
                .default_value(100.)
        });
        cx.subscribe(&slider, |this, _, event, cx| {
            if let SliderEvent::Change(value) = event
                && let Some(photo) = &mut this.photo
            {
                photo.crop.zoom = value.start();
                photo.crop.clamp(&photo.image);
                cx.notify();
            }
        })
        .detach();
        let load = net::spawn(cx, source.load());
        cx.spawn_in(window, async move |this, cx| {
            let result = load.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(photo) => {
                        this.slider
                            .update(cx, |s, cx| s.set_value(photo.crop.zoom, window, cx));
                        this.photo = Some(photo);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            chat: settings.chat.clone(),
            client: settings.client.clone(),
            origin: settings.origin.clone(),
            photo: None,
            slider,
            drag_start: Point::default(),
            saving: false,
            error: None,
        }
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(photo) = &self.photo else { return };
        if self.saving {
            return;
        }
        self.saving = true;
        self.error = None;
        cx.notify();
        let client = self.client.clone();
        let origin = self.origin.clone();
        let crop = photo.crop;
        let image = photo.image.clone();
        let save = net::spawn(cx, async move {
            let png = tokio::task::spawn_blocking(move || crop.png(&image))
                .await
                .map_err(|_| "Could not prepare the image.")?
                .map_err(|e| e.to_string())?;
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                let file = upload_bytes(&client, &origin, "avatar.png", png).await?;
                client
                    .request::<SetAvatar>(SetImageParams {
                        file_id: Some(file.id),
                    })
                    .await
                    .map_err(|e| describe(&e))
            })
            .await
            .map_err(|_| "Saving your avatar timed out. Please try again.")?
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(member) => {
                    if let Some(file) = member.avatar
                        && let Some(photo) = &this.photo
                    {
                        this.chat
                            .update(cx, |chat, _| {
                                chat.avatar_source = Some(Original {
                                    file_name: file.name,
                                    bytes: photo.bytes.clone(),
                                    crop,
                                });
                            })
                            .ok();
                    }
                    window.close_dialog(cx);
                }
                Err(message) => {
                    this.saving = false;
                    this.error = Some(message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn preview(
        &self,
        photo: &Photo,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = palette(cx);
        let diameter =
            ui_px(232., cx).min((window.viewport_size().height - ui_px(260., cx)).max(px(96.)));
        let preview = photo.preview.clone();
        let (x, y, side) = photo.crop.square();
        let (w, h) = (photo.image.width(), photo.image.height());
        div()
            .id("avatar-crop")
            .debug_selector(|| "avatar-crop".into())
            .tab_index(0)
            .aria_label("Reposition avatar with arrow keys")
            .size(diameter)
            .flex_none()
            .rounded_full()
            .bg(colors.raised)
            .border_1()
            .border_color(colors.media_ink.opacity(0.1))
            .focus_visible(|el| el.border_color(colors.focus))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let scale = bounds.size.width / side as f32;
                        let image = Bounds::new(
                            bounds.origin - point(scale * x as f32, scale * y as f32),
                            size(scale * w as f32, scale * h as f32),
                        );
                        if let Err(e) = window.paint_image(
                            bounds,
                            image,
                            Corners::all(bounds.size.width / 2.),
                            preview,
                            0,
                            false,
                        ) {
                            tracing::warn!(%e, "painting avatar preview");
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .relative()
            .when(!self.saving, |el| {
                el.cursor(gpui::CursorStyle::OpenHand)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                            this.drag_start = event.position
                        }),
                    )
                    .on_drag(photo.crop, |_, _, _, cx| cx.new(|_| gpui::Empty))
                    .on_drag_move(
                        cx.listener(|this, event: &gpui::DragMoveEvent<Crop>, _, cx| {
                            let delta = event.event.position - this.drag_start;
                            let photo = this.photo.as_mut().unwrap();
                            let scale =
                                photo.crop.side() as f32 / f32::from(event.bounds.size.width);
                            photo.crop.center = event.drag(cx).center
                                - point(f32::from(delta.x) * scale, f32::from(delta.y) * scale);
                            photo.crop.clamp(&photo.image);
                            cx.notify();
                        }),
                    )
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                        let photo = this.photo.as_mut().unwrap();
                        let step = (photo.crop.side() as f32 / 100.).max(1.);
                        match event.keystroke.key.as_str() {
                            "up" => photo.crop.center.y += step,
                            "down" => photo.crop.center.y -= step,
                            "left" => photo.crop.center.x += step,
                            "right" => photo.crop.center.x -= step,
                            _ => return,
                        }
                        photo.crop.clamp(&photo.image);
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, window, cx| {
                        let photo = this.photo.as_mut().unwrap();
                        let delta = f32::from(event.delta.pixel_delta(px(20.)).y);
                        photo.crop.zoom = (photo.crop.zoom + delta * 0.25).clamp(100., MAX_ZOOM);
                        photo.crop.clamp(&photo.image);
                        this.slider
                            .update(cx, |s, cx| s.set_value(photo.crop.zoom, window, cx));
                        cx.stop_propagation();
                        cx.notify();
                    }))
            })
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        v_flex()
            .gap(space::LG)
            .text_color(colors.heading)
            .when_some(self.photo.as_ref(), |el, photo| {
                let zoom = photo.crop.zoom;
                el.child(
                    v_flex()
                        .items_center()
                        .gap(space::MD)
                        .py(space::MD)
                        .bg(colors.navigation)
                        .rounded(radius::PANEL)
                        .child(self.preview(photo, window, cx))
                        .child(
                            div()
                                .type_role(Type::Caption)
                                .text_color(colors.secondary)
                                .child(
                                    if photo.image.dimensions()
                                        == (photo.crop.side(), photo.crop.side())
                                    {
                                        "Zoom in to reposition"
                                    } else {
                                        "Drag to reposition"
                                    },
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .gap(space::MD)
                        .type_role(Type::Label)
                        .child("Zoom")
                        .child(
                            div()
                                .flex_1()
                                .debug_selector(|| "avatar-zoom".into())
                                .child(
                                    Slider::new(&self.slider)
                                        .text_color(colors.accent)
                                        .disabled(self.saving)
                                        .accessibility_label("Avatar zoom"),
                                ),
                        )
                        .child(
                            div()
                                .w(ui(44.))
                                .text_right()
                                .debug_selector(move || format!("avatar-zoom-{zoom:.0}"))
                                .child(format!("{zoom:.0}%")),
                        ),
                )
            })
            .when(self.photo.is_none() && self.error.is_none(), |el| {
                el.child("Loading image…")
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .debug_selector(|| "avatar-error".into())
                        .type_role(Type::Label)
                        .text_color(colors.danger)
                        .child(error),
                )
            })
            .child(
                h_flex()
                    .gap(space::SM)
                    .pt(space::MD)
                    .border_t_1()
                    .border_color(colors.rule)
                    .when_some(self.photo.as_ref(), |el, photo| {
                        el.child(
                            Button::new("avatar-reset")
                                .ghost()
                                .label("Reset")
                                .debug_selector(|| "avatar-reset".into())
                                .disabled(self.saving || photo.crop == photo.initial)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let photo = this.photo.as_mut().unwrap();
                                    photo.crop = photo.initial;
                                    this.slider
                                        .update(cx, |s, cx| s.set_value(100., window, cx));
                                    cx.notify();
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("avatar-cancel")
                            .label("Cancel")
                            .debug_selector(|| "avatar-cancel".into())
                            .disabled(self.saving)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("avatar-apply")
                            .primary()
                            .label(if self.saving { "Saving…" } else { "Apply" })
                            .debug_selector(|| "avatar-apply".into())
                            .disabled(self.photo.is_none() || self.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                    ),
            )
    }
}
