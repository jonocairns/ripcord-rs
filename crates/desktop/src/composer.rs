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
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _,
    input::{
        Escape, IndentInline, InlineToken, InputContent, InputEvent, MoveDown, MoveUp, Textarea,
        TextareaState,
    },
    v_flex,
};
use ripcord_client::State;

/// The composer's text in wire form, ready for `messages.send`.
pub struct Submit(pub String);

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// What the menu shows and the field displays, such as `@alice`.
    pub label: String,
    /// The wire token, such as `<@12>`.
    pub token: String,
}

pub struct Composer {
    pub input: Entity<TextareaState>,
    state: Arc<State>,
    /// The typed trigger's byte range and the matches, while the menu shows.
    completion: Option<(Range<usize>, Vec<Candidate>)>,
    selected: usize,
    _subscription: Subscription,
}

impl EventEmitter<Submit> for Composer {}

impl Composer {
    pub fn new(state: Arc<State>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });
        let _subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Change => this.update_completion(cx),
                InputEvent::PressEnter { shift: false, .. } => {
                    if this.completion.is_some() {
                        this.accept(window, cx);
                    } else {
                        this.submit(window, cx);
                    }
                }
                _ => {}
            });
        Self {
            input,
            state,
            completion: None,
            selected: 0,
            _subscription,
        }
    }

    pub fn set_state(&mut self, state: Arc<State>) {
        self.state = state;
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
            let candidates = candidates(&self.state, trigger, query);
            (!candidates.is_empty()).then_some((start..cursor, candidates))
        });
        if next.as_ref().map(|(range, _)| range.start)
            != self.completion.as_ref().map(|c| c.0.start)
        {
            self.selected = 0;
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

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wire = to_wire(&self.input.read(cx).content());
        if wire.trim().is_empty() {
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.completion = None;
        cx.emit(Submit(wire.trim().to_string()));
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some((_, candidates)) = &self.completion else {
            return false;
        };
        let len = candidates.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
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

/// Up to eight members or custom emoji whose name starts with `query`,
/// ignoring case.
fn candidates(state: &State, trigger: char, query: &str) -> Vec<Candidate> {
    let query = query.to_lowercase();
    let mut found: Vec<Candidate> = match trigger {
        '@' => state
            .members
            .values()
            .filter(|m| !m.banned && m.name.to_lowercase().starts_with(&query))
            .map(|m| Candidate {
                label: format!("@{}", m.name),
                token: format!("<@{}>", m.id),
            })
            .collect(),
        _ => Vec::new(),
    };
    found.sort_by_key(|c| c.label.to_lowercase());
    found.truncate(8);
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

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let menu = self.completion.as_ref().map(|(_, candidates)| {
            v_flex()
                .id("completions")
                .role(gpui::Role::ListBox)
                .aria_label("Suggestions")
                .absolute()
                .bottom_full()
                .left_0()
                .mb_1()
                .w(px(280.))
                .p_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .children(candidates.iter().enumerate().map(|(ix, candidate)| {
                    let selected = ix == self.selected;
                    div()
                        .id(("completion", ix))
                        .role(gpui::Role::ListBoxOption)
                        .aria_label(SharedString::from(candidate.label.clone()))
                        .aria_selected(selected)
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .when(selected, |el| {
                            el.bg(theme.accent).font_weight(FontWeight::SEMIBOLD)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.selected = ix;
                            this.accept(window, cx);
                        }))
                        .child(candidate.label.clone())
                }))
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
            .child(Textarea::new(&self.input).aria_label("Message composer"))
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
}
