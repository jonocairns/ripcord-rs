//! The message composer: a proportional multi-line field with its own
//! `@member` and `:emoji:` completion, since gpui-component only completes in
//! its monospace code editor.
//!
//! Accepting a completion replaces the typed `@que` with an atomic inline
//! token whose id is the wire token (`<@12>` or `<:party:3>`), so sending
//! never has to guess which text was meant as a mention.

use std::{ops::Range, sync::Arc};

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, canvas, deferred, div, img, point,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Icon, Sizable as _,
    button::ButtonVariants as _,
    h_flex,
    input::{
        Escape, IndentInline, InlineToken, InputContent, InputEvent, InputToken, MoveDown, MoveUp,
        Textarea, TextareaState,
    },
    popover::Popover,
    scroll::Scrollbar,
    v_flex,
};
use gpui_kit_assets::IconName;
use ripcord_client::State;

use crate::{
    chat::DirectNames,
    messages::QUICK_REACTIONS,
    theme::{Role, TypeStyle as _, palette, radius, size, space, ui},
    widgets,
};

/// Keep the exact input, including tokens and whitespace, until the reply.
pub struct Submit {
    pub content: InputContent,
    pub serial: u64,
}

impl Submit {
    pub fn wire(&self) -> String {
        to_wire(&self.content).trim().to_owned()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// What the menu shows and the field displays, such as `@alice`.
    pub label: String,
    /// The wire token, such as `<@12>`.
    pub token: String,
    /// The custom emoji's image URL, shown beside its name.
    pub image: Option<String>,
}

pub struct Composer {
    pub input: Entity<TextareaState>,
    inline: bool,
    state: Arc<State>,
    participants: Option<Vec<i64>>,
    names: DirectNames,
    draft_serial: u64,
    /// The server's HTTP origin, for custom emoji images.
    origin: String,
    /// The typed trigger's byte range and the matches, while the menu shows.
    completion: Option<(Range<usize>, Vec<Candidate>)>,
    selected: usize,
    scroll: gpui::ScrollHandle,
    _subscription: Subscription,
}

/// The text changed and is not empty: the user is typing.
pub struct Typed;

impl EventEmitter<Submit> for Composer {}
impl EventEmitter<Typed> for Composer {}

impl Composer {
    pub(crate) const MAX_ROWS: usize = 8;

    pub fn new(
        state: Arc<State>,
        origin: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, Self::MAX_ROWS)
                .submit_on_enter(true)
        });
        let _subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    this.update_completion(cx);
                    if !this.input.read(cx).value().is_empty() {
                        cx.emit(Typed);
                    }
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    if this.completion.is_some() {
                        this.accept(window, cx);
                    } else {
                        this.submit(window, cx);
                    }
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                _ => {}
            });
        Self {
            input,
            inline: false,
            state,
            participants: None,
            names: DirectNames::default(),
            draft_serial: 0,
            origin,
            completion: None,
            selected: 0,
            scroll: gpui::ScrollHandle::new(),
            _subscription,
        }
    }

    /// The chat bar draws its own focus border around the input and buttons.
    pub fn inline(mut self) -> Self {
        self.inline = true;
        self
    }

    pub(crate) fn set_state(
        &mut self,
        state: Arc<State>,
        participants: Option<Vec<i64>>,
        names: DirectNames,
        cx: &mut Context<Self>,
    ) {
        self.state = state;
        self.participants = participants;
        self.names = names;
        if self.completion.is_some() {
            self.update_completion(cx);
        }
    }

    pub fn set_placeholder(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_placeholder(text, window, cx));
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_disabled(disabled, cx));
    }

    /// The labels of the completion menu, for tests.
    pub fn completions(&self) -> Vec<String> {
        self.completion
            .iter()
            .flat_map(|(_, candidates)| candidates.iter().map(|c| c.label.clone()))
            .collect()
    }

    fn update_completion(&mut self, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let text = input.value();
        let cursor = input.cursor();
        let next = completion_query(&text, cursor).and_then(|(start, trigger, query)| {
            let candidates = candidates(
                &self.state,
                self.participants.as_deref(),
                &self.names,
                &self.origin,
                trigger,
                query,
            );
            (!candidates.is_empty()).then_some((start..cursor, candidates))
        });
        if next
            .as_ref()
            .is_some_and(|(_, items)| self.selected >= items.len())
            || next.as_ref().map(|(range, _)| range.start)
                != self.completion.as_ref().map(|c| c.0.start)
        {
            self.selected = 0;
        }
        if next != self.completion {
            self.scroll.scroll_to_item(self.selected);
        }
        self.completion = next;
        cx.notify();
    }

    /// Replaces the typed trigger with the selected candidate's token.
    pub fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((range, candidates)) = self.completion.take() else {
            return;
        };
        let Some(candidate) = candidates.get(self.selected) else {
            return;
        };
        let token = InlineToken::new(candidate.token.clone(), candidate.label.clone());
        self.input.update(cx, |input, cx| {
            if input
                .replace_range_with_token(range, token, window, cx)
                .is_ok()
            {
                input.insert(" ", window, cx);
            }
        });
        self.completion = None;
        cx.notify();
    }

    /// Inserts `text` at the caret, keeping the draft and its tokens, and
    /// gives the field its focus back.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.insert(text, window, cx);
        });
    }

    /// Leave the text in place so a failed request keeps the draft.
    pub fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.completion = None;
        cx.emit(Submit {
            content: self.input.read(cx).content(),
            serial: self.draft_serial,
        });
    }

    /// The text in wire form, trimmed.
    pub fn wire(&self, cx: &gpui::App) -> String {
        to_wire(&self.input.read(cx).content()).trim().to_string()
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore(self.draft_serial, InputContent::new(""), window, cx);
    }

    pub fn restore(
        &mut self,
        serial: u64,
        content: InputContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.draft_serial = serial;
        self.input
            .update(cx, |input, cx| input.set_value(content, window, cx));
        self.completion = None;
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some((_, candidates)) = &self.completion else {
            return false;
        };
        let len = candidates.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
        true
    }
}

/// The completion trigger before `cursor`: the byte offset of `@` or `:`,
/// which one, and the word typed after it. The trigger must start a word, and
/// `:` needs at least one character so that `a: b` opens no menu.
pub fn completion_query(text: &str, cursor: usize) -> Option<(usize, char, &str)> {
    let before = text.get(..cursor)?;
    let word_start = before
        .char_indices()
        .rev()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '-' || *c == '.'))
        .map(|(ix, _)| ix)?;
    let trigger = before[word_start..].chars().next()?;
    let query = &before[word_start + trigger.len_utf8()..];
    let starts_word = before[..word_start]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    match trigger {
        '@' if starts_word => Some((word_start, '@', query)),
        ':' if starts_word && !query.is_empty() => Some((word_start, ':', query)),
        _ => None,
    }
}

/// DM mentions include every match: all ten participants can share a name.
fn candidates(
    state: &State,
    participants: Option<&[i64]>,
    names: &DirectNames,
    origin: &str,
    trigger: char,
    query: &str,
) -> Vec<Candidate> {
    let query = query.to_lowercase();
    let mut found: Vec<Candidate> = match trigger {
        '@' => state
            .members
            .values()
            .filter(|m| participants.is_none_or(|ids| ids.contains(&m.id)))
            .filter(|m| !m.banned && m.name.to_lowercase().starts_with(&query))
            .map(|m| Candidate {
                label: format!("@{}", names.label(m)),
                token: format!("<@{}>", m.id),
                image: None,
            })
            .collect(),
        _ => state
            .emojis
            .values()
            .filter(|e| e.name.starts_with(&query))
            .map(|e| Candidate {
                label: format!(":{}:", e.name),
                token: format!("<:{}:{}>", e.name, e.id),
                image: Some(format!("{origin}{}", e.file.path())),
            })
            .collect(),
    };
    found.sort_by_key(|c| c.label.to_lowercase());
    if trigger != '@' || participants.is_none() {
        found.truncate(8);
    }
    found
}

/// The text with each token replaced by its wire form.
pub fn to_wire(content: &InputContent) -> String {
    let text = content.text();
    let mut wire = String::with_capacity(text.len());
    let mut at = 0;
    for span in content.tokens() {
        let range = span.range();
        wire.push_str(&text[at..range.start]);
        wire.push_str(span.token().id());
        at = range.end;
    }
    wire.push_str(&text[at..]);
    wire
}

/// Wire content as composer text, with each mention and custom emoji token
/// as an inline token again, for editing a sent message.
pub(crate) fn from_wire(wire: &str, state: &State, names: &DirectNames) -> InputContent {
    let mut text = String::with_capacity(wire.len());
    let mut tokens = Vec::new();
    let mut rest = wire;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        let token = rest.find('>').map(|end| &rest[..=end]).and_then(|t| {
            let inner = t.strip_prefix('<')?.strip_suffix('>')?;
            let label = if let Some(id) = inner.strip_prefix('@') {
                format!("@{}", names.label(state.members.get(&id.parse().ok()?)?))
            } else {
                let (name, _) = inner.strip_prefix(':')?.rsplit_once(':')?;
                format!(":{name}:")
            };
            Some((t, label))
        });
        match token {
            Some((token, label)) => {
                tokens.push((
                    text.len()..text.len() + label.len(),
                    token.to_string(),
                    label.clone(),
                ));
                text.push_str(&label);
                rest = &rest[token.len()..];
            }
            None => {
                text.push('<');
                rest = &rest[1..];
            }
        }
    }
    text.push_str(rest);
    tokens.into_iter().fold(
        InputContent::new(text.clone()),
        |content, (range, id, label)| {
            content
                .clone()
                .with_token(range, InlineToken::new(id, label))
                .unwrap_or(content)
        },
    )
}

/// The host owns the draft and subscribes to `Submit`. The bar only needs an
/// inline composer, the host's send state and an optional file picker.
pub(crate) struct ComposerBar {
    pub focused: bool,
    pub has_attachments: bool,
    pub ready: bool,
}

impl ComposerBar {
    pub fn render(
        self,
        composer: &Entity<Composer>,
        on_attach: Option<impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>,
        cx: &gpui::App,
    ) -> gpui::Div {
        let colors = palette(cx);
        let input = composer.read(cx).input.read(cx);
        let editable = input.is_editable();
        let show_send = self.has_attachments || !input.value().trim().is_empty();
        let picker = quick_emoji(composer.clone(), editable, cx);
        h_flex()
            .debug_selector(|| "composer-bar".into())
            .min_h(size::COMPOSER)
            .flex_none()
            .p(space::SM)
            .gap(space::XS)
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(if self.focused {
                colors.focus.opacity(0.7)
            } else {
                colors.rule
            })
            .bg(colors.raised)
            .when_some(on_attach, |el, on_attach| {
                el.child(
                    widgets::button("attach")
                        .ghost()
                        .size(ui(32.))
                        .p_0()
                        .child(
                            h_flex()
                                .flex_none()
                                .size(ui(20.))
                                .rounded_full()
                                .justify_center()
                                .bg(colors.secondary)
                                .text_color(colors.raised)
                                .child(Icon::new(IconName::Plus).size(ui(14.))),
                        )
                        .accessibility_label("Attach files")
                        .tooltip("Attach files")
                        .when(!editable, widgets::disable)
                        .on_click(on_attach),
                )
            })
            .child(div().flex_1().min_w_0().child(composer.clone()))
            .child(picker)
            .when(show_send, |el| {
                let composer = composer.clone();
                el.child(
                    widgets::icon_button("send-message", IconName::SendHorizontal, "Send message")
                        .debug_selector(|| "send-message".into())
                        .size(ui(32.))
                        .tooltip("Send message (Enter)")
                        .text_color(if self.ready && editable {
                            colors.accent
                        } else {
                            colors.secondary
                        })
                        .when(!self.ready || !editable, widgets::disable)
                        .on_click(move |_, window, cx| {
                            composer.update(cx, |composer, cx| {
                                composer
                                    .input
                                    .update(cx, |input, cx| input.focus(window, cx));
                                composer.submit(window, cx);
                            });
                        }),
                )
            })
    }
}

fn quick_emoji(composer: Entity<Composer>, editable: bool, cx: &gpui::App) -> Popover {
    Popover::new("quick-emoji")
        .anchor(gpui::Anchor::BottomRight)
        .trigger(
            widgets::icon_button("emoji", IconName::FaceSlightlySmiling, "Emoji")
                .size(ui(32.))
                .text_color(palette(cx).secondary)
                .when(!editable, widgets::disable)
                .debug_selector(|| "emoji".into()),
        )
        .content(move |_, _, cx| {
            let colors = palette(cx);
            v_flex()
                .gap(space::SM)
                .child(
                    div()
                        .type_role(Role::Section)
                        .text_color(colors.secondary)
                        .child("Quick emoji"),
                )
                .child(
                    h_flex()
                        .gap(ui(2.))
                        .children(QUICK_REACTIONS.iter().enumerate().map(|(ix, &emoji)| {
                            let composer = composer.clone();
                            widgets::emoji_button(("quick-emoji", ix), emoji, cx)
                                .child(emoji)
                                .debug_selector(move || format!("quick-emoji-{ix}"))
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    composer.update(cx, |c, cx| c.insert(emoji, window, cx));
                                }))
                        })),
                )
        })
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let menu = self.completion.as_ref().map(|(_, candidates)| {
            let inline = self.inline;
            let scroll = self.scroll.clone();
            let selected = self.selected;
            let list = v_flex()
                .id("completions")
                .role(gpui::Role::ListBox)
                .aria_label("Suggestions")
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .p(space::XS)
                .pr(space::MD)
                .type_role(Role::Navigation)
                .text_color(colors.body)
                .children(candidates.iter().enumerate().map(|(ix, candidate)| {
                    let selected = ix == self.selected;
                    h_flex()
                        .id(("completion", ix))
                        .debug_selector(move || format!("completion-{ix}"))
                        .flex_none()
                        .role(gpui::Role::ListBoxOption)
                        .gap(space::SM)
                        .aria_label(SharedString::from(candidate.label.clone()))
                        .aria_selected(selected)
                        .px(space::SM)
                        .py(space::XS)
                        .rounded(radius::SM)
                        .cursor_pointer()
                        .when(!selected, |el| el.hover(|el| el.bg(colors.hover)))
                        .when(selected, |el| {
                            el.bg(colors.control_highlight)
                                .text_color(colors.heading)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.selected = ix;
                            this.accept(window, cx);
                            this.input.update(cx, |input, cx| input.focus(window, cx));
                        }))
                        .children(
                            candidate
                                .image
                                .clone()
                                .map(|url| img(url).size(ui(20.)).flex_none()),
                        )
                        .child(div().min_w_0().truncate().child(candidate.label.clone()))
                }));
            let menu = div()
                .relative()
                .occlude()
                .debug_selector(|| "suggestions".into())
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(colors.control_border)
                .bg(colors.raised)
                .shadow_md();
            // Only prepaint knows the actual space above a growing textarea.
            // Inline chat clips at the conversation edges; the edit dialog's
            // popover is deferred so it can extend outside the dialog body.
            let anchor = canvas(
                move |input, window, cx| {
                    let bounds = window.content_mask().bounds;
                    let gap = crate::ui_px(4., cx);
                    let top = bounds.top().max(crate::app::caption_height(window, cx)) + gap;
                    let bottom = input.top() - if inline { crate::ui_px(16., cx) } else { gap };
                    let height = (bottom - top).max(crate::ui_px(40., cx));
                    let width =
                        crate::ui_px(280., cx).min((bounds.size.width - gap * 2.).max(px(0.)));
                    let left = input
                        .left()
                        .min(bounds.right() - gap - width)
                        .max(bounds.left() + gap);
                    let mut menu = menu
                        .w(width)
                        .child(list.max_h(height - px(2.)))
                        .child(Scrollbar::vertical(&scroll))
                        .into_any_element();
                    let measured =
                        menu.layout_as_root(gpui::size(width.into(), height.into()), window, cx);
                    // Compare outer heights: at fractional display scales the
                    // snapped borders aren't exactly two logical pixels.
                    window.with_global_id("suggestions".into(), |id, window| {
                        window.with_element_state(id, |previous, _| {
                            if previous.is_some_and(|height| measured.height < height) {
                                scroll.scroll_to_item(selected);
                            }
                            ((), measured.height)
                        });
                    });
                    menu.prepaint_at(point(left, (bottom - measured.height).max(top)), window, cx);
                    menu
                },
                |_, mut menu, window, cx| menu.paint(window, cx),
            )
            .absolute()
            .inset_0();
            if inline {
                anchor.into_any_element()
            } else {
                deferred(anchor)
                    .with_priority(gpui_base::POPUP_PRIORITY)
                    .into_any_element()
            }
        });
        div()
            .relative()
            .key_context("Composer")
            // While the menu shows, these keys drive it instead of the field.
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.move_selection(-1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.move_selection(1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.completion.is_some() {
                    this.accept(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.completion.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .children(menu)
            .child(
                Textarea::new(&self.input)
                    .when(self.inline, |field| field.small().appearance(false))
                    .type_role(Role::Input)
                    .text_color(colors.body)
                    .token(|token, _, cx| {
                        let colors = palette(cx);
                        InputToken::new(token)
                            .rounded(radius::SM)
                            .type_role(Role::Input)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.mention)
                            .when(!token.is_selected(), |el| {
                                el.bg(colors.mention.opacity(0.14))
                                    .border_color(gpui::transparent_black())
                            })
                    })
                    .disabled(!self.input.read(cx).is_editable())
                    .aria_label("Message composer"),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_start_a_word_and_stop_at_the_cursor() {
        assert_eq!(completion_query("hi @al", 6), Some((3, '@', "al")));
        assert_eq!(completion_query("@", 1), Some((0, '@', "")));
        assert_eq!(
            completion_query("hi @alice there", 9),
            Some((3, '@', "alice"))
        );
        assert_eq!(completion_query("hi @alice there", 15), None);
        assert_eq!(completion_query("bob@alice", 9), None);
        assert_eq!(completion_query("nice :pa", 8), Some((5, ':', "pa")));
        assert_eq!(completion_query("ratio 1:2", 9), None);
        assert_eq!(completion_query("a: b", 2), None);
        assert_eq!(completion_query("日本 @ä", 10), Some((7, '@', "ä")));
        // A multi-byte character just before the cursor's word.
        assert_eq!(completion_query("hi 😀", 7), None);
        assert_eq!(completion_query("it’", 5), None);
        assert_eq!(completion_query("。", 3), None);
        assert_eq!(completion_query("。@a", 5), None);
    }

    #[test]
    fn tokens_become_their_wire_form_and_text_stays() {
        let text = "hi @alice and @bob@x.com <@9>";
        let content = InputContent::new(text)
            .with_token(3..9, InlineToken::new("<@12>", "@alice"))
            .unwrap();
        assert_eq!(to_wire(&content), "hi <@12> and @bob@x.com <@9>");
    }

    #[test]
    fn wire_tokens_round_trip_through_composer_text() {
        let ready = serde_json::json!({
            "protocolVersion": ripcord_client::protocol::PROTOCOL_VERSION,
            "server": {"id": "s", "name": "s", "description": null, "version": "1", "hasPassword": false, "allowNewUsers": true},
            "me": {"id": 1, "identity": "me", "totpEnabled": false, "mustChangePassword": false},
            "roles": [], "categories": [], "channels": [], "channelPermissions": [], "emojis": [], "readStates": [],
            "members": [{"id": 12, "name": "alice", "bio": null, "bannerColor": null, "roleIds": [], "banned": false, "status": "online", "createdAt": 1}]
        });
        let mut state = State::new(serde_json::from_value(ready).unwrap());
        for id in 13..=21 {
            let mut member = state.members[&12].clone();
            member.id = id;
            member.name = "Alice".into();
            state.members.insert(id, member);
        }
        let wire = "hi <@12> <:party:3> a<b <@404>";
        let channel = DirectNames::default();
        let options = candidates(&state, None, &channel, "", '@', "ali");
        assert_eq!(options.len(), 8);
        assert_eq!(options[0].label, "@alice");
        let content = from_wire(wire, &state, &channel);
        assert_eq!(content.text().as_ref(), "hi @alice :party: a<b <@404>");
        assert_eq!(to_wire(&content), wire);
        let content = from_wire(wire, &state, &DirectNames::new(&state));
        assert_eq!(content.text().as_ref(), "hi @alice #12 :party: a<b <@404>");
        assert_eq!(to_wire(&content), wire);
    }
}
