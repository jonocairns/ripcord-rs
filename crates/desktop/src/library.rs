//! Local component examples. The library never borrows a chat session or its drafts.

use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::{Notification, NotificationType},
    switch::Switch,
    text::MarkdownExtensions,
    v_flex,
};
use gpui_kit_assets::IconName;
use ripcord_client::{
    State,
    protocol::{PresenceStatus, voice::VoiceState},
};

use crate::{
    chat::{
        avatar,
        call::{CallTone, call_control, mixer_control, voice_tile},
        channel_row, member_row,
    },
    composer::{Composer, ComposerBar, Submit},
    messages::{MessageRow, history_error, mention_tag, reaction_chip, unavailable_notice},
    settings::{
        ReleaseDelay, controls, labelled_input, status_control, wide_row, with_banner_colour,
    },
    theme::{Role, TypeStyle as _, palette, radius, size, space},
    ui, ui_px,
};

pub fn entry() -> Button {
    Button::new("component-library")
        .debug_selector(|| "component-library".into())
        .ghost()
        .accessibility_label("Developer · Component library")
        .on_click(|_, window, cx| {
            let library = cx.new(|cx| Library::new(window, cx));
            crate::app::open_dialog(window, cx, move |dialog, window, cx| {
                let viewport = window.viewport_size();
                let height = viewport.height - crate::app::caption_height(window, cx) - px(64.);
                dialog
                    .centered()
                    .w(ui_px(1120., cx).min(viewport.width - px(32.)))
                    .p_0()
                    .child(div().h(height).child(library.clone()))
            });
        })
}

struct Library {
    page: &'static str,
    examples: Arc<State>,
    selected: i64,
    reacted: [bool; 2],
    voice: VoiceState,
    output: Entity<crate::mixer::Output>,
    status: PresenceStatus,
    show_avatar: bool,
    show_errors: bool,
    registration: bool,
    saved_registration: bool,
    expanded: bool,
    delay: Entity<ReleaseDelay>,
    inputs: [Entity<InputState>; 3],
    action: Option<&'static str>,
    composer: Entity<Composer>,
    sent: Option<String>,
    _subscriptions: [Subscription; 3],
}

impl Library {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let examples = Arc::new(State::new(serde_json::from_value(serde_json::json!({
            "protocolVersion": ripcord_client::protocol::PROTOCOL_VERSION,
            "server": {"id":"local", "name":"Local", "version":"1", "hasPassword":false, "allowNewUsers":true},
            "me": {"id":1, "identity":"jonosma", "totpEnabled":false, "mustChangePassword":false},
            "members": [
                {"id":1, "name":"jonosma", "roleIds":[], "banned":false, "status":"online", "createdAt":1},
                {"id":2, "name":"Ben", "roleIds":[], "banned":false, "status":"away", "createdAt":1},
                {"id":3, "name":"Maya", "roleIds":[], "banned":false, "status":"offline", "createdAt":1}
            ],
            "channels": [
                {"id":1, "kind":"text", "name":"General Text", "position":0, "private":false},
                {"id":2, "kind":"text", "name":"screenshots", "position":1, "private":false},
                {"id":3, "kind":"text", "name":"weekend-photography-and-field-recordings", "position":2, "private":true}
            ]
        })).expect("local component examples")));
        let composer =
            cx.new(|cx| Composer::new(examples.clone(), String::new(), window, cx).inline());
        composer.update(cx, |composer, cx| {
            composer.set_placeholder("Message #General Text".into(), window, cx)
        });
        let colour = cx.new(|cx| InputState::new(window, cx).default_value("#12"));
        let subscriptions = [
            cx.subscribe(&colour, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.observe(&composer, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &composer,
                window,
                |this, composer, event: &Submit, window, cx| {
                    let text = event.wire();
                    if !text.is_empty() {
                        this.sent = Some(text);
                        composer.update(cx, |composer, cx| composer.clear(window, cx));
                        cx.notify();
                    }
                },
            ),
        ];
        Self {
            page: "Messages",
            examples,
            selected: 1,
            reacted: [true, false],
            voice: VoiceState::default(),
            output: cx.new(|_| crate::mixer::Output::default()),
            status: PresenceStatus::Online,
            show_avatar: true,
            show_errors: true,
            registration: false,
            saved_registration: false,
            expanded: false,
            delay: cx.new(|cx| {
                let input = cx.new(|cx| InputState::new(window, cx).default_value("20"));
                ReleaseDelay::new(input, window, cx)
            }),
            inputs: [
                cx.new(|cx| InputState::new(window, cx).placeholder("Your name")),
                colour,
                cx.new(|cx| InputState::new(window, cx).default_value("jonosma")),
            ],
            action: None,
            composer,
            sent: None,
            _subscriptions: subscriptions,
        }
    }

    fn messages(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let row = |id, person, time: &str| {
            let author = self.examples.members[&person].name.clone();
            MessageRow {
                id,
                avatar: (id != 2).then(|| avatar(&author, person, 40.).into_any_element()),
                ends_group: id != 1,
                author,
                time: time.into(),
                edited: false,
                mentioned: id == 3,
            }
        };
        let reactions = ["👀", "🔥"].into_iter().enumerate().map(|(i, emoji)| {
            let on = self.reacted[i];
            reaction_chip(i, emoji, None, 1 + usize::from(on), on, colors)
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(|el| el.border_color(colors.focus))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.reacted[i] = !this.reacted[i];
                    cx.notify();
                }))
        });
        let markdown = crate::messages::message_markdown(
            "library-markdown",
            "Use `join` for [tonight’s game](#game).\n\n\
             ```\njoin lobby\n```\n\n\
             | Map | Start |\n| --- | --- |\n| Harbour | 20:00 |",
            colors,
        )
        .markdown_extensions(MarkdownExtensions::default().raw_html(false))
        .on_link_click(|_, _, window, cx| {
            window.push_notification(Notification::info("Preview link only."), cx);
        });
        let focused = self
            .composer
            .read(cx)
            .input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let bar = ComposerBar {
            focused,
            has_attachments: false,
            ready: true,
        }
        .render(
            &self.composer,
            None::<fn(&gpui::ClickEvent, &mut Window, &mut App)>,
            cx,
        );
        v_flex()
            .child(section("Message row · grouped lines", cx))
            .child(row(1, 2, "19:38").render("Anyone up for a game tonight?", colors))
            .child(row(2, 2, "19:39").render("Thinking around 8.", colors))
            .child(section("Mention · selected and available reactions", cx))
            .child(
                row(3, 3, "19:41").render(
                    v_flex()
                        .gap(space::XS)
                        .child(
                            h_flex()
                                .gap(space::XS)
                                .child(mention_tag("jonosma", colors))
                                .child("ready?"),
                        )
                        .child(h_flex().gap(space::XS).children(reactions)),
                    colors,
                ),
            )
            .child(section("Composer · sends stay here", cx))
            .child(
                div()
                    .debug_selector(|| "library-composer".into())
                    .child(bar),
            )
            .when_some(self.sent.clone(), |el, text| {
                el.child(
                    row(5, 1, "Now")
                        .render(text, colors)
                        .debug_selector(|| "library-sent".into())
                        .mt(ui(10.)),
                )
            })
            .child(section("Markdown · link, code and table", cx))
            .child(row(4, 3, "19:45").render(markdown, colors))
    }

    fn navigation(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = || v_flex().max_w_full().p(space::SM).rounded(radius::CONTROL);
        v_flex()
            .child(section("Channels · selected, unread and private", cx))
            .child(
                panel()
                    .bg(palette(cx).navigation)
                    .w(size::CHANNELS)
                    .children(self.examples.channels.values().map(|ch| {
                        let id = ch.id;
                        channel_row(
                            ch,
                            self.selected == id,
                            if id == 2 && self.selected != id { 3 } else { 0 },
                            false,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected = id;
                            cx.notify();
                        }))
                    })),
            )
            .child(section("Members · online, away and offline", cx))
            .child(
                panel().bg(palette(cx).chat).w(size::MEMBERS).children(
                    self.examples
                        .members
                        .values()
                        .map(|member| member_row(member, member.name.clone(), "", cx)),
                ),
            )
    }

    fn voice(&self, cx: &Context<Self>) -> impl IntoElement {
        let mic = if self.voice.mic_muted {
            call_control(
                "sample-mic",
                "Unmute",
                IconName::MicOff,
                CallTone::Silenced,
                cx,
            )
        } else {
            call_control("sample-mic", "Mute", IconName::Mic, CallTone::Normal, cx)
        }
        .toggled(self.voice.mic_muted);
        let camera = if self.voice.webcam_enabled {
            call_control(
                "sample-camera",
                "Turn camera off",
                IconName::Video,
                CallTone::Active,
                cx,
            )
        } else {
            call_control(
                "sample-camera",
                "Turn camera on",
                IconName::VideoOff,
                CallTone::Silenced,
                cx,
            )
        }
        .toggled(self.voice.webcam_enabled);
        v_flex()
            .child(section("Voice · local mic and camera states", cx))
            .child(
                v_flex()
                    .p(space::LG)
                    .rounded(radius::PANEL)
                    .gap(space::MD)
                    .bg(palette(cx).stage)
                    .child(div().h(ui(230.)).child(voice_tile(
                        "Maya",
                        3,
                        avatar("Maya", 3, 88.).into_any_element(),
                        self.voice,
                        !self.voice.mic_muted,
                        self.output.read(cx).voice_muted(3),
                        cx,
                    )))
                    .child(
                        h_flex()
                            .justify_center()
                            .gap(space::SM)
                            .child(camera.on_click(cx.listener(|this, _, _, cx| {
                                this.voice.webcam_enabled = !this.voice.webcam_enabled;
                                cx.notify();
                            })))
                            .child(mic.debug_selector(|| "sample-mic".into()).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.voice.mic_muted = !this.voice.mic_muted;
                                    cx.notify();
                                }),
                            ))
                            .child(crate::mixer::popover(
                                mixer_control(
                                    "sample-mixer",
                                    self.output.read(cx).master_muted(),
                                    false,
                                    cx,
                                ),
                                self.output.clone(),
                                vec![(3, "Maya".into(), true)],
                            ))
                            .child(
                                call_control(
                                    "sample-leave",
                                    "Leave preview",
                                    IconName::PhoneOff,
                                    CallTone::Leave,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.voice = VoiceState::default();
                                        this.page = "Messages";
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
    }

    fn server_controls(&self, cx: &Context<Self>) -> impl IntoElement {
        let option = |id, icon, title, detail, open| {
            controls::choice(id, Some(icon), title, detail, self.registration == open, cx).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.registration = open;
                    cx.notify();
                }),
            )
        };
        v_flex()
            .child(section(
                "Choices and save bar · try changing the policy",
                cx,
            ))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(space::MD)
                    .child(option(
                        "sample-invite",
                        IconName::Link2,
                        "Invite only",
                        "Require a code to join.",
                        false,
                    ))
                    .child(option(
                        "sample-open",
                        IconName::Users,
                        "Open registration",
                        "Allow sign-ups without a code.",
                        true,
                    )),
            )
            .when(self.registration != self.saved_registration, |el| {
                el.child(
                    controls::save_bar(
                        Button::new("sample-cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.registration = this.saved_registration;
                                cx.notify();
                            })),
                        Button::new("sample-save")
                            .label("Save example")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.saved_registration = this.registration;
                                cx.notify();
                            })),
                        cx,
                    )
                    .mt(space::MD),
                )
            })
            .child(section("Expandable permission row", cx))
            .child(
                controls::summary_row(
                    ("sample-role", 1),
                    controls::role_icon(palette(cx).online),
                    "Moderator",
                    "3 members",
                    self.expanded,
                    div().child("Read & send"),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.expanded = !this.expanded;
                    cx.notify();
                })),
            )
            .when(self.expanded, |el| {
                el.child(
                    controls::rail(cx).child("Members can read and send messages in this channel."),
                )
            })
    }

    fn controls(&self, cx: &Context<Self>) -> impl IntoElement {
        let [name, colour, identity] = &self.inputs;
        let swatch = crate::parse_color(colour.read(cx).value().trim());
        let field = || {
            v_flex()
                .flex_1()
                .flex_basis(ui(160.))
                .min_w_0()
                .gap(space::XS)
        };
        let notifications = Button::new("preview-notifications")
            .debug_selector(|| "preview-notifications".into())
            .outline()
            .label("Preview notification")
            .tooltip("Choose an in-app notification to preview")
            .dropdown_caret(true)
            .dropdown_menu(|mut menu, _, _| {
                for (label, kind) in [
                    ("Info", NotificationType::Info),
                    ("Success", NotificationType::Success),
                    ("Warning", NotificationType::Warning),
                    ("Error", NotificationType::Error),
                ] {
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        window.push_notification(
                            Notification::new()
                                .with_type(kind)
                                .message(format!("{label} preview")),
                            cx,
                        );
                    }));
                }
                menu
            });
        let button = |label: &'static str| {
            Button::new(label)
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.action = Some(label);
                    cx.notify();
                }))
        };
        v_flex()
            .child(section(
                "Buttons · primary, secondary, destructive and disabled",
                cx,
            ))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(space::SM)
                    .child(button("Save").primary())
                    .child(button("Cancel").outline())
                    .child(button("Delete").danger())
                    .child(
                        Button::new("disabled")
                            .primary()
                            .label("Save")
                            .disabled(true),
                    ),
            )
            .when_some(self.action, |el, label| {
                el.child(
                    div()
                        .mt(space::SM)
                        .type_role(Role::Caption)
                        .child(format!("{label} preview only.")),
                )
            })
            .child(section("Inputs · normal, error and disabled", cx))
            .child(
                h_flex()
                    .items_start()
                    .flex_wrap()
                    .gap(space::SM)
                    .child(field().child(labelled_input(
                        "Display name",
                        Input::new(name).aria_label("Display name"),
                    )))
                    .child(with_banner_colour(
                        field(),
                        colour,
                        swatch,
                        swatch.is_none(),
                        cx,
                    ))
                    .child(field().child(labelled_input(
                        "Username",
                        Input::new(identity).aria_label("Username").disabled(true),
                    ))),
            )
            .child(section("Segmented control, switch and checkbox", cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(space::MD)
                    .child(status_control(
                        Some(self.status),
                        |this, status, _, cx| {
                            this.status = status;
                            cx.notify();
                        },
                        cx,
                    ))
                    .child(
                        Switch::new("preview-avatar")
                            .checked(self.show_avatar)
                            .accessibility_label("Show avatar")
                            .on_change(cx.listener(|this, value: &bool, _, cx| {
                                this.show_avatar = *value;
                                cx.notify();
                            })),
                    )
                    .child("Show avatar")
                    .when(self.show_avatar, |el| el.child(avatar("Ben", 2, 32.)))
                    .child(
                        Checkbox::new("preview-errors")
                            .debug_selector(|| "preview-errors".into())
                            .label("Show alerts")
                            .checked(self.show_errors)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.show_errors = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(section("Settings · slider and precise input", cx))
            .child(wide_row(
                "Release delay",
                "How long the shortcut stays active after you let go.",
                self.delay.clone(),
                false,
                cx,
            ))
            .child(section("Notifications · tooltip and popup menu", cx))
            .child(h_flex().child(notifications))
            .when(self.show_errors, |el| {
                el.child(section("Error banner and unavailable conversation", cx))
                    .child(history_error(
                        "Connection timed out",
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.show_errors = false;
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(div().mt(space::SM).child(unavailable_notice(cx)))
            })
    }
}

fn section(label: &'static str, cx: &App) -> gpui::Div {
    div()
        .mt(space::LG)
        .pt(space::MD)
        .pb(space::SM)
        .border_t_1()
        .border_color(palette(cx).rule)
        .type_role(Role::Label)
        .text_color(palette(cx).secondary)
        .child(label)
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let examples = match self.page {
            "Messages" => self.messages(window, cx).into_any_element(),
            "Navigation" => self.navigation(cx).into_any_element(),
            "Voice" => self.voice(cx).into_any_element(),
            "Server settings" => self.server_controls(cx).into_any_element(),
            _ => self.controls(cx).into_any_element(),
        };
        h_flex()
            .key_context("ComponentLibrary")
            .size_full()
            .items_stretch()
            .bg(colors.chat)
            .text_color(colors.body)
            .type_role(Role::Navigation)
            .child(
                v_flex()
                    .flex_none()
                    .w(ui(186.))
                    .bg(colors.navigation)
                    .p(space::MD)
                    .gap(space::XS)
                    .child(div().p(space::SM).type_role(Role::Title).child("Developer"))
                    .child(
                        div()
                            .p(space::SM)
                            .type_role(Role::Section)
                            .text_color(colors.secondary)
                            .child("Component library"),
                    )
                    .children(
                        [
                            "Messages",
                            "Navigation",
                            "Voice",
                            "Controls",
                            "Server settings",
                        ]
                        .into_iter()
                        .map(|page| {
                            let selected = self.page == page;
                            Button::new(page)
                                .ghost()
                                .toggled(selected)
                                .debug_selector(move || format!("library-{page}"))
                                .when(selected, |b| b.bg(colors.selected))
                                .child(div().w_full().type_role(Role::Navigation).child(page))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.page = page;
                                    cx.notify();
                                }))
                        }),
                    ),
            )
            .child(
                div()
                    .id(self.page)
                    .flex_1()
                    .min_w_0()
                    .overflow_y_scroll()
                    .p(space::LG)
                    .child(
                        div()
                            .type_role(Role::Title)
                            .text_color(colors.heading)
                            .child(self.page),
                    )
                    .child(examples),
            )
    }
}
