use super::*;
use crate::{
    chat,
    messages::{MessageRow, mention_tag},
    store,
    theme::zoom_size,
};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels,
};
use gpui_component::switch::Switch;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Preview {
    zoom: u16,
    avatars: bool,
}

impl Preview {
    const DEFAULT: Self = Self {
        zoom: 100,
        avatars: true,
    };

    fn row(self, cx: &App) -> impl IntoElement {
        let colors = palette(cx);
        let avatar = if self.avatars {
            img(chat::DUSK.clone())
                .size(size::AVATAR)
                .rounded_full()
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element()
        } else {
            chat::avatar("Maya", 1, 40.).into_any_element()
        };
        let message = MessageRow {
            id: 0,
            author: "Maya".into(),
            time: "19:41".into(),
            avatar: Some(
                div()
                    .size(size::AVATAR)
                    .debug_selector(move || {
                        if self.avatars {
                            "preview-avatar"
                        } else {
                            "preview-initial"
                        }
                        .into()
                    })
                    .child(avatar)
                    .into_any_element(),
            ),
            edited: false,
            mentioned: false,
        };
        let body = h_flex()
            .flex_wrap()
            .gap_x(space::XS)
            .child(mention_tag("jonosma", colors))
            .child("did you finish the new map?");
        div()
            .border_1()
            .border_color(colors.rule)
            .rounded(radius::PANEL)
            .py(space::MD)
            .overflow_hidden()
            .child(PreviewRow {
                rem: zoom_size(self.zoom),
                row: message.render(body, colors).into_any_element(),
            })
    }
}

impl SettingsView {
    pub(super) fn render_appearance(&self, cx: &Context<Self>) -> AnyElement {
        let colors = palette(cx);
        let chat = self.chat.upgrade().unwrap();
        let saved = Preview {
            zoom: (cx.theme().font_size / zoom_size(100) * 100.).round() as u16,
            avatars: chat.read(cx).messages.read(cx).show_avatars,
        };
        let preview = self.appearance.unwrap_or(saved);
        let change = move |this: &mut Self, next: Preview, cx: &mut Context<Self>| {
            this.appearance = (next != saved).then_some(next);
            cx.notify();
        };
        let label = |title, detail| {
            v_flex()
                .min_w_0()
                .child(
                    div()
                        .type_role(Type::Title)
                        .text_color(colors.heading)
                        .child(title),
                )
                .child(
                    div()
                        .type_role(Type::Caption)
                        .text_color(colors.secondary)
                        .child(detail),
                )
        };
        v_flex()
            .gap(space::XL)
            .child(
                v_flex()
                    .gap(space::MD)
                    .child(
                        div()
                            .type_role(Type::Heading)
                            .text_color(colors.heading)
                            .child("Chat preview"),
                    )
                    .child(preview.row(cx)),
            )
            .child(
                v_flex()
                    .gap(space::SM)
                    .child(label(
                        "Interface zoom",
                        "Preview text and spacing at a different scale.",
                    ))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap(space::XS)
                            .children(store::ZOOM_LEVELS.map(|zoom| {
                                let selected = preview.zoom == zoom;
                                Button::new(("zoom", u64::from(zoom)))
                                    .label(format!("{zoom}%"))
                                    .debug_selector(move || format!("zoom-{zoom}"))
                                    .toggled(selected)
                                    .when(selected, |b| {
                                        b.border_1()
                                            .border_color(colors.accent)
                                            .text_color(colors.accent)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        change(this, Preview { zoom, ..preview }, cx)
                                    }))
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap(space::MD)
                    .child(
                        label(
                            "Show avatars",
                            "Switch off to see initials in messages instead.",
                        )
                        .flex_1(),
                    )
                    .child(
                        div().debug_selector(|| "show-avatars".into()).child(
                            Switch::new("show-avatars")
                                .checked(preview.avatars)
                                .color(colors.accent)
                                .accessibility_label("Show avatars in messages")
                                .on_change(cx.listener(move |this, avatars: &bool, _, cx| {
                                    change(
                                        this,
                                        Preview {
                                            avatars: *avatars,
                                            ..preview
                                        },
                                        cx,
                                    )
                                })),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(space::SM)
                    .border_t_1()
                    .border_color(colors.rule)
                    .pt(space::LG)
                    .child(
                        Button::new("restore-defaults")
                            .ghost()
                            .label("Restore defaults")
                            .debug_selector(|| "restore-defaults".into())
                            .disabled(preview == Preview::DEFAULT)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                change(this, Preview::DEFAULT, cx)
                            })),
                    )
                    .child(
                        Button::new("apply-preview")
                            .primary()
                            .label("Apply preview")
                            .debug_selector(|| "apply-preview".into())
                            .disabled(self.appearance.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let chat = chat.read(cx);
                                store::save_appearance(&chat.dir, preview.zoom, preview.avatars);
                                let messages = chat.messages.clone();
                                messages.update(cx, |list, cx| {
                                    list.show_avatars = preview.avatars;
                                    cx.notify();
                                });
                                crate::apply_zoom(preview.zoom, cx);
                                this.appearance = None;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}

// GPUI resolves rems separately during layout, prepaint and paint. Scope all
// three to the sample so trying a zoom level never moves the controls.
struct PreviewRow {
    rem: Pixels,
    row: AnyElement,
}

impl Element for PreviewRow {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let id = window.with_rem_size(Some(self.rem), |window| self.row.request_layout(window, cx));
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_rem_size(Some(self.rem), |window| {
            self.row.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_rem_size(Some(self.rem), |window| self.row.paint(window, cx));
    }
}
