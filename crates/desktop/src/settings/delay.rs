use super::*;
use gpui_base::ValueMapping;
use gpui_component::slider::{Slider, SliderEvent, SliderState};

/// The slider holds the last accepted delay while the number is being edited.
pub(crate) struct ReleaseDelay {
    input: Entity<InputState>,
    slider: Entity<SliderState>,
    invalid: bool,
}

impl ReleaseDelay {
    pub(crate) fn new(
        input: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        const MAX: f32 = ptt::MAX_DELAY_MS as f32;
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(MAX)
                .step(1.)
                // Leave the first tenth of the track for 0–20 ms. The slider's
                // keyboard and accessibility values are still milliseconds.
                .mapping(ValueMapping::custom(
                    |ms| (ms / MAX).sqrt(),
                    |x| x * x * MAX,
                ))
                .default_value(Prefs::default().push_release_delay_ms as f32)
        });
        cx.subscribe_in(&slider, window, |this, _, event, window, cx| {
            if let SliderEvent::Change(value) = event {
                this.invalid = false;
                this.set_number(value.end() as u64, window, cx);
            }
        })
        .detach();
        cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                this.accept(window, cx);
            }
            InputEvent::Change => {
                // Restoring the previous value also sends Change. Keep the
                // explanation until the user starts a new edit.
                if value(&this.input, cx) != this.slider.read(cx).value().end().to_string() {
                    this.invalid = false;
                }
                cx.notify();
            }
            _ => {}
        })
        .detach();
        Self {
            input,
            slider,
            invalid: false,
        }
    }

    fn set_number(&self, ms: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value(ms.to_string(), window, cx));
        cx.notify();
    }

    pub(super) fn reset(&mut self, ms: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.invalid = false;
        self.slider
            .update(cx, |s, cx| s.set_value(ms as f32, window, cx));
        self.set_number(ms, window, cx);
    }

    pub(super) fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.invalid = false;
        self.set_number(self.slider.read(cx).value().end() as u64, window, cx);
    }

    pub(super) fn clear_error(&mut self, cx: &mut Context<Self>) {
        if self.invalid {
            self.invalid = false;
            cx.notify();
        }
    }

    pub(super) fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<u64> {
        let text = value(&self.input, cx);
        let Some(ms) = text
            .parse::<u64>()
            .ok()
            .filter(|ms| *ms <= ptt::MAX_DELAY_MS && !text.starts_with('+'))
        else {
            self.revert(window, cx);
            self.invalid = true;
            return None;
        };
        self.clear_error(cx);
        if text != ms.to_string() || self.slider.read(cx).value().end() != ms as f32 {
            self.reset(ms, window, cx);
        }
        Some(ms)
    }
}

impl Render for ReleaseDelay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        v_flex()
            .gap(space::XS)
            .child(
                h_flex()
                    .gap(space::MD)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "delay-slider".into())
                            .capture_key_down(cx.listener(
                                |this, event: &gpui::KeyDownEvent, window, cx| {
                                    let delta = match event.keystroke.key.as_str() {
                                        "pageup" => 100.,
                                        "pagedown" => -100.,
                                        _ => return,
                                    };
                                    cx.stop_propagation();
                                    this.slider.update(cx, |slider, cx| {
                                        slider.step_thumb(false, delta, window, cx)
                                    });
                                },
                            ))
                            .child(
                                Slider::new(&self.slider)
                                    .bg(colors.accent)
                                    .text_color(colors.accent)
                                    .accessibility_label("Release delay in milliseconds"),
                            ),
                    )
                    .child(
                        div()
                            .w(ui(88.))
                            .flex_none()
                            .debug_selector(|| "delay-number".into())
                            .capture_action(cx.listener(
                                |this, _: &gpui_component::input::Escape, window, cx| {
                                    this.revert(window, cx);
                                    cx.stop_propagation();
                                },
                            ))
                            .child(
                                Input::new(&self.input)
                                    .aria_label("Release delay in milliseconds, 0 to 2000")
                                    .suffix(
                                        div()
                                            .type_role(Type::Caption)
                                            .text_color(colors.secondary)
                                            .child("ms"),
                                    ),
                            ),
                    ),
            )
            .when(self.invalid, |el| {
                el.child(
                    div()
                        .type_role(Type::Caption)
                        .text_color(colors.danger)
                        .debug_selector(|| "delay-error".into())
                        .child("Previous delay restored. Use a whole number from 0 to 2000 ms."),
                )
            })
    }
}
