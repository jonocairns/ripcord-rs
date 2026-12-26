//! Local viewport for a watched screen. Keep the decoded frame at its native size.
use std::{cell::Cell, rc::Rc};

use gpui::{
    AppContext as _, Bounds, Context, CursorStyle, DragMoveEvent, EntityId, FocusHandle,
    InteractiveElement as _, IntoElement, MouseButton, ObjectFit, ParentElement as _, Pixels,
    Point, Size, StatefulInteractiveElement as _, Styled as _, Window, canvas, div, point,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
};

use super::{Frame, Stage};
use crate::theme::{palette, radius, space, ui};

#[derive(Clone, Copy, Default)]
struct Layout {
    viewport: Bounds<Pixels>,
    fitted: Size<Pixels>,
}

#[derive(Clone, Copy)]
struct View {
    scale: f32,
    // Fraction of the image, so the same detail stays centred when moving windows.
    offset: Point<f32>,
}

impl Layout {
    fn clamp(self, size: Size<Pixels>, offset: Point<Pixels>) -> Point<Pixels> {
        let clamp = |offset: Pixels, image: Pixels, viewport: Pixels| {
            let limit = ((image - viewport) / 2.).max(px(0.));
            offset.clamp(-limit, limit)
        };
        point(
            clamp(offset.x, size.width, self.viewport.size.width),
            clamp(offset.y, size.height, self.viewport.size.height),
        )
    }
}

impl View {
    fn image(self, layout: Layout) -> Bounds<Pixels> {
        let size = layout.fitted.map(|dimension| dimension * self.scale);
        let offset = point(size.width * self.offset.x, size.height * self.offset.y);
        Bounds::centered_at(layout.viewport.center() + layout.clamp(size, offset), size)
    }

    fn transform(&mut self, layout: Layout, scale: f32, anchor: Point<Pixels>, pan: Point<Pixels>) {
        let old = self.image(layout);
        if old.size.width <= px(0.) || old.size.height <= px(0.) {
            return;
        }
        let scale = scale.clamp(1., 5.);
        let center = anchor + (old.center() - anchor) * (scale / self.scale) + pan;
        self.scale = scale;
        let size = layout.fitted.map(|dimension| dimension * scale);
        let offset = layout.clamp(size, center - layout.viewport.center());
        self.offset = point(offset.x / size.width, offset.y / size.height);
    }
}

struct Pan(EntityId);

pub(super) struct Zoom {
    view: View,
    layout: Rc<Cell<Layout>>,
    drag: Point<Pixels>,
    focus: FocusHandle,
}

impl Zoom {
    pub(super) fn new(cx: &Context<Stage>) -> Self {
        Self {
            view: View {
                scale: 1.,
                offset: Point::default(),
            },
            layout: Rc::default(),
            drag: Point::default(),
            focus: cx.focus_handle(),
        }
    }

    fn zoom(&mut self, scale: f32, anchor: Option<Point<Pixels>>) {
        let layout = self.layout.get();
        self.view.transform(
            layout,
            scale,
            anchor.unwrap_or(layout.viewport.center()),
            Point::default(),
        );
    }

    fn pan(&mut self, delta: Point<Pixels>) {
        let layout = self.layout.get();
        self.view
            .transform(layout, self.view.scale, layout.viewport.center(), delta);
    }

    pub(super) fn render(
        &self,
        frame: &Frame,
        window: &Window,
        cx: &Context<Stage>,
    ) -> impl IntoElement + use<> {
        let frame = frame.clone();
        let layout = self.layout.clone();
        let view = self.view;
        let picture = canvas(
            |_, _, _| (),
            move |viewport, _, window, _| {
                #[cfg(target_os = "macos")]
                let size = gpui::size(
                    objc2_core_video::CVPixelBufferGetWidth(&frame.0).into(),
                    objc2_core_video::CVPixelBufferGetHeight(&frame.0).into(),
                );
                #[cfg(not(target_os = "macos"))]
                let size = frame.0.size(0);
                let fitted = ObjectFit::Contain.get_bounds(viewport, size).size;
                layout.set(Layout { viewport, fitted });
                let image = view.image(layout.get());
                #[cfg(target_os = "macos")]
                window.paint_surface(image, frame.0);
                #[cfg(not(target_os = "macos"))]
                if let Err(e) =
                    window.paint_image(viewport, image, Default::default(), frame.0, 0, false)
                {
                    tracing::warn!(%e, "painting shared screen");
                }
            },
        )
        .size_full();
        let controls = h_flex()
            .absolute()
            .top(space::SM)
            .left(space::SM)
            .rounded(radius::SM)
            .bg(palette(cx).raised)
            .when(
                !(window.last_input_was_keyboard() && self.focus.contains_focused(window, cx)),
                |el| el.opacity(0.).group_hover("screen", |el| el.opacity(1.)),
            )
            .children(
                [
                    ("zoom-out", "Zoom out", "−".to_owned(), view.scale - 0.1),
                    (
                        "zoom-reset",
                        "Reset zoom",
                        format!("{:.0}%", view.scale * 100.),
                        1.,
                    ),
                    ("zoom-in", "Zoom in", "+".to_owned(), view.scale + 0.1),
                ]
                .map(|(id, title, label, scale)| {
                    Button::new(id)
                        .ghost()
                        .xsmall()
                        .label(label)
                        .w(if id == "zoom-reset" { ui(54.) } else { ui(28.) })
                        .accessibility_label(title)
                        .tooltip(title)
                        .on_click(cx.listener(move |stage, _, window, cx| {
                            let zoom = stage.zoom.as_mut().unwrap();
                            if !window.last_input_was_keyboard() {
                                zoom.focus.focus(window, cx);
                            }
                            zoom.zoom(scale, None);
                            cx.notify();
                        }))
                }),
            );
        div()
            .id("screen-view")
            .group("screen")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .on_key_down(cx.listener(|stage, event: &gpui::KeyDownEvent, _, cx| {
                let zoom = stage.zoom.as_mut().unwrap();
                let step = px(40.);
                match event.keystroke.key.as_str() {
                    "+" | "=" => zoom.zoom(zoom.view.scale + 0.1, None),
                    "-" => zoom.zoom(zoom.view.scale - 0.1, None),
                    "0" => zoom.zoom(1., None),
                    "left" => zoom.pan(point(step, px(0.))),
                    "right" => zoom.pan(point(-step, px(0.))),
                    "up" => zoom.pan(point(px(0.), step)),
                    "down" => zoom.pan(point(px(0.), -step)),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .id("screen-picture")
                    .size_full()
                    .child(picture)
                    .on_scroll(cx.listener(|stage, event: &gpui::ScrollEvent, _, cx| {
                        if !stage.detached && !event.modifiers.secondary(cx) {
                            return;
                        }
                        let dy = f32::from(event.delta.pixel_delta(px(20.)).y);
                        let zoom = stage.zoom.as_mut().unwrap();
                        zoom.zoom(
                            zoom.view.scale + (dy / 200.).clamp(-0.1, 0.1),
                            Some(event.position),
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .on_pinch(cx.listener(|stage, event: &gpui::PinchEvent, _, cx| {
                        let zoom = stage.zoom.as_mut().unwrap();
                        zoom.zoom(zoom.view.scale * (1. + event.delta), Some(event.position));
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .when(view.scale > 1., |el| {
                        el.cursor(CursorStyle::OpenHand)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|stage, event: &gpui::MouseDownEvent, _, _| {
                                    stage.zoom.as_mut().unwrap().drag = event.position;
                                }),
                            )
                            .on_drag(Pan(cx.entity_id()), |_, _, _, cx| cx.new(|_| gpui::Empty))
                            .on_drag_move(cx.listener(
                                |stage, event: &DragMoveEvent<Pan>, _, cx| {
                                    if event.drag(cx).0 != cx.entity_id() {
                                        return;
                                    }
                                    let zoom = stage.zoom.as_mut().unwrap();
                                    zoom.pan(event.event.position - zoom.drag);
                                    zoom.drag = event.event.position;
                                    cx.notify();
                                },
                            ))
                    }),
            )
            .child(controls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn zoom_anchors_the_pointer_and_pan_stops_at_the_picture_edges() {
        let layout = Layout {
            viewport: Bounds::new(point(px(30.), px(60.)), size(px(400.), px(300.))),
            fitted: size(px(400.), px(200.)),
        };
        let mut view = View {
            scale: 1.,
            offset: Point::default(),
        };
        let anchor = point(px(330.), px(185.));
        view.transform(layout, 2., anchor, Point::default());
        // The point 75% across and 37.5% down must stay under the cursor.
        assert_eq!(view.image(layout).origin, point(px(-270.), px(35.)));
        view.transform(layout, 2., anchor, point(px(1000.), px(-500.)));
        let image = view.image(layout);
        assert_eq!(image.left(), layout.viewport.left());
        assert_eq!(image.bottom(), layout.viewport.bottom());
        view.transform(layout, 10., anchor, Point::default());
        assert_eq!(view.image(layout).size, size(px(2000.), px(1000.)));
        view.transform(layout, 0.5, anchor, Point::default());
        assert_eq!(
            view.image(layout),
            Bounds::new(point(px(30.), px(110.)), layout.fitted)
        );
    }

    #[test]
    fn a_blocked_pan_does_not_move_the_picture_when_popped_out() {
        let tile = Layout {
            viewport: Bounds::new(Point::default(), size(px(640.), px(180.))),
            fitted: size(px(320.), px(180.)),
        };
        let popout = Layout {
            viewport: Bounds::new(Point::default(), size(px(800.), px(460.))),
            fitted: size(px(800.), px(450.)),
        };
        let mut view = View {
            scale: 1.5,
            offset: Point::default(),
        };
        view.transform(tile, 1.5, tile.viewport.center(), point(px(40.), px(-18.)));
        assert_eq!(view.image(popout).center(), point(px(400.), px(185.)));
    }
}
