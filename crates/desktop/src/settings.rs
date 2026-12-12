//! Settings and the owner's administration, shown in place of the channel:
//! the account (profile, presence, password, 2FA), voice and video devices
//! with the push-to-talk key, server settings and the
//! ownership claim, channels and categories with private channels and
//! overrides, roles, and invites. Each page shows only to members holding its
//! permission. Moderation lives on member profiles in `chat.rs`.

use std::sync::Arc;

use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    notification::Notification,
    radio::{Radio, RadioGroup},
    v_flex,
};
use gpui_kit_assets::IconName;
use ripcord_client::{
    Client, State,
    protocol::{
        ChannelKind, ChannelOverride, ChannelPermission, Empty, FileRef, Invite, OWNER_ROLE_ID,
        Permission, PresenceStatus, TempFile,
        methods::{
            CategoryIdParams, ChangePassword, ChangePasswordParams, ChannelIdParams,
            ChannelOverrideSubject, ClaimOwnership, ClaimOwnershipParams, CreateCategory,
            CreateCategoryParams, CreateChannel, CreateChannelParams, CreateEmoji,
            CreateEmojiParams, CreateInvite, CreateInviteParams, CreateRole, DeleteCategory,
            DeleteChannel, DeleteChannelOverride, DeleteEmoji, DeleteInvite, DeleteRole,
            EmojiIdParams, GetChannelOverrides, InviteIdParams, ListInvites, PasswordAndCodeParams,
            PasswordParams, RenameEmoji, RenameEmojiParams, ReorderCategories,
            ReorderCategoriesParams, ReorderChannels, ReorderChannelsParams, RoleIdParams,
            SetAvatar, SetBanner, SetChannelOverride, SetChannelOverrideParams, SetDefaultRole,
            SetImageParams, SetServerLogo, SetStatus, SetStatusParams, TotpConfirm,
            TotpConfirmParams, TotpDisable, TotpRegenerateRecoveryCodes, TotpSetup,
            TotpSetupOutput, UpdateCategory, UpdateCategoryParams, UpdateChannel,
            UpdateChannelParams, UpdateProfile, UpdateProfileParams, UpdateRole, UpdateRoleParams,
            UpdateServerSettings, UpdateServerSettingsParams,
        },
    },
};

use crate::{
    chat::{
        ChatView, call, call_renewing, local_date, profile_card, profile_cover, role_tag,
        upload_file,
    },
    media::{audio, capture, ptt},
    net,
    voice::{Prefs, Voice},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Account,
    Voice,
    Server,
    Channels,
    Roles,
    Invites,
    Emoji,
}

impl Page {
    fn label(self) -> &'static str {
        match self {
            Page::Account => "My account",
            Page::Voice => "Voice & video",
            Page::Server => "Overview",
            Page::Channels => "Channels",
            Page::Roles => "Roles",
            Page::Invites => "Invites",
            Page::Emoji => "Emoji",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Page::Account => IconName::UserRound,
            Page::Voice => IconName::Mic,
            Page::Server => IconName::Server,
            Page::Channels => IconName::Hash,
            Page::Roles => IconName::Shield,
            Page::Invites => IconName::Link2,
            Page::Emoji => IconName::FaceSlightlySmiling,
        }
    }
}

pub struct Inputs {
    pub name: Entity<InputState>,
    pub bio: Entity<TextareaState>,
    pub banner: Entity<InputState>,
    pub current_password: Entity<InputState>,
    pub new_password: Entity<InputState>,
    pub totp_password: Entity<InputState>,
    pub totp_code: Entity<InputState>,
    pub server_name: Entity<InputState>,
    pub server_description: Entity<TextareaState>,
    pub server_password: Entity<InputState>,
    pub claim_token: Entity<InputState>,
    /// The name for a new category or channel, or a category rename.
    pub new_name: Entity<InputState>,
    pub channel_name: Entity<InputState>,
    pub channel_topic: Entity<InputState>,
    pub override_user: Entity<InputState>,
    pub role_name: Entity<InputState>,
    pub role_color: Entity<InputState>,
    pub invite_uses: Entity<InputState>,
    /// The name for a new custom emoji, or a rename.
    pub emoji_name: Entity<InputState>,
    /// A push-to-talk keybind, such as `Control+Space`.
    pub push_to_talk: Entity<InputState>,
}

impl Inputs {
    fn reset_profile(&self, state: &State, window: &mut Window, cx: &mut gpui::App) {
        if let Some(me) = state.my_member() {
            self.name
                .update(cx, |i, cx| i.set_value(me.name.clone(), window, cx));
            self.bio.update(cx, |i, cx| {
                i.set_value(me.bio.clone().unwrap_or_default(), window, cx)
            });
            self.banner.update(cx, |i, cx| {
                i.set_value(me.banner_color.clone().unwrap_or_default(), window, cx)
            });
        }
    }

    fn reset_server(&self, state: &State, window: &mut Window, cx: &mut gpui::App) {
        self.server_name.update(cx, |i, cx| {
            i.set_value(state.server.name.clone(), window, cx)
        });
        self.server_description.update(cx, |i, cx| {
            i.set_value(
                state.server.description.clone().unwrap_or_default(),
                window,
                cx,
            )
        });
        self.server_password
            .update(cx, |i, cx| i.set_value("", window, cx));
    }
}

fn input(
    placeholder: &str,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .masked(masked)
    })
}

pub struct SettingsView {
    client: Arc<Client>,
    /// The server's HTTP origin, for uploads and image URLs.
    origin: String,
    state: Arc<State>,
    chat: WeakEntity<ChatView>,
    focus: gpui::FocusHandle,
    editing_image: Option<&'static str>,
    pub page: Page,
    pub inputs: Inputs,
    /// `Me::totp_enabled` holds until the next `ready`, so enrolment here
    /// tracks its own result.
    totp_enabled: bool,
    totp_setup: Option<TotpSetupOutput>,
    recovery_codes: Vec<String>,
    pub channel: Option<i64>,
    pub overrides: Vec<ChannelOverride>,
    pub role: Option<i64>,
    role_permissions: Vec<Permission>,
    pub invites: Vec<Invite>,
    /// Input and output device names and cameras, listed when the voice page
    /// opens.
    pub devices: Option<(Vec<String>, Vec<String>, Vec<capture::Camera>)>,
}

/// `SEND_MESSAGES` as "Send messages".
fn permission_label(name: &str) -> String {
    let words = name.to_lowercase().replace('_', " ");
    let mut chars = words.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn channel_permission_label(permission: ChannelPermission) -> &'static str {
    match permission {
        ChannelPermission::ViewChannel => "View",
        ChannelPermission::SendMessages => "Send messages",
        ChannelPermission::Join => "Join",
        ChannelPermission::Speak => "Speak",
        ChannelPermission::ShareScreen => "Share screen",
        ChannelPermission::Webcam => "Webcam",
        ChannelPermission::Unknown => "Unknown",
    }
}

fn notify_done<V: 'static>(
    message: &'static str,
) -> impl FnOnce(&mut V, Empty, &mut Window, &mut Context<V>) + 'static {
    move |_, _, window, cx| window.push_notification(Notification::success(message), cx)
}

fn value(input: &Entity<InputState>, cx: &gpui::App) -> String {
    input.read(cx).value().trim().to_string()
}

fn heading(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

fn section(title: &'static str, cx: &gpui::App) -> impl IntoElement {
    div()
        .mt_1()
        .border_t_1()
        .border_color(cx.theme().border)
        .pt_4()
        .child(heading(title))
}

fn field(label: &'static str, input: &Entity<InputState>) -> impl IntoElement {
    labelled_input(label, Input::new(input).aria_label(label))
}

fn inline_field(label: &'static str, input: &Entity<InputState>) -> impl IntoElement {
    div().flex_1().min_w_0().child(field(label, input))
}

fn labelled_input(label: &'static str, input: impl IntoElement) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
        .child(input)
}

impl SettingsView {
    pub fn new(
        client: Arc<Client>,
        origin: String,
        state: Arc<State>,
        chat: WeakEntity<ChatView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inputs = Inputs {
            name: input("Display name", false, window, cx),
            bio: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 5)
                    .placeholder("A short bio for your profile")
            }),
            banner: input("#5865f2", false, window, cx),
            current_password: input("Current password", true, window, cx),
            new_password: input("New password", true, window, cx),
            totp_password: input("Password", true, window, cx),
            totp_code: input("123456", false, window, cx),
            server_name: input("Server name", false, window, cx),
            server_description: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 5)
                    .placeholder("Description")
            }),
            server_password: input("New join password", true, window, cx),
            claim_token: input("Secret token from the server log", true, window, cx),
            new_name: input("Name", false, window, cx),
            channel_name: input("Channel name", false, window, cx),
            channel_topic: input("Topic", false, window, cx),
            override_user: input("Username", false, window, cx),
            role_name: input("Role name", false, window, cx),
            role_color: input("#99aab5", false, window, cx),
            invite_uses: input("Unlimited", false, window, cx),
            emoji_name: input("party_parrot", false, window, cx),
            push_to_talk: input("Control+Space", false, window, cx),
        };
        inputs.reset_profile(&state, window, cx);
        inputs.reset_server(&state, window, cx);
        for input in [
            &inputs.name,
            &inputs.banner,
            &inputs.server_name,
            &inputs.server_password,
        ] {
            cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        for input in [&inputs.bio, &inputs.server_description] {
            cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            focus,
            editing_image: None,
            totp_enabled: state.me.totp_enabled,
            client,
            origin,
            state,
            chat,
            page: Page::Account,
            inputs,
            totp_setup: None,
            recovery_codes: Vec::new(),
            channel: None,
            overrides: Vec::new(),
            role: None,
            role_permissions: Vec::new(),
            invites: Vec::new(),
            devices: None,
        }
    }

    /// Follows the client's state and drops a selection that went away.
    pub fn refresh(&mut self, state: Arc<State>, cx: &mut Context<Self>) {
        if self
            .channel
            .is_some_and(|id| !state.channels.contains_key(&id))
        {
            self.channel = None;
        }
        if self.role.is_some_and(|id| !state.roles.contains_key(&id)) {
            self.role = None;
        }
        self.state = state;
        if !self.pages().contains(&self.page) {
            self.page = Page::Account;
        }
        cx.notify();
    }

    /// The pages the caller may open.
    pub fn pages(&self) -> Vec<Page> {
        let s = &self.state;
        let mut pages = vec![Page::Account, Page::Voice, Page::Server];
        if s.has_permission(Permission::ManageChannels)
            || s.has_permission(Permission::ManageCategories)
            || s.has_permission(Permission::ManageChannelPermissions)
        {
            pages.push(Page::Channels);
        }
        if s.has_permission(Permission::ManageRoles) {
            pages.push(Page::Roles);
        }
        if s.has_permission(Permission::ManageInvites) {
            pages.push(Page::Invites);
        }
        if s.has_permission(Permission::ManageEmojis) {
            pages.push(Page::Emoji);
        }
        pages
    }

    pub fn open(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.page = page;
        if page == Page::Invites {
            call::<ListInvites, _>(
                &self.client,
                Empty {},
                window,
                cx,
                |this, invites, _, cx| {
                    this.invites = invites;
                    cx.notify();
                },
            );
        }
        if page == Page::Voice {
            let keybind = self
                .voice(cx)
                .and_then(|v| v.read(cx).prefs.push_to_talk.clone())
                .unwrap_or_default();
            self.inputs
                .push_to_talk
                .update(cx, |i, cx| i.set_value(keybind, window, cx));
            let listed = cx.background_spawn(async {
                let (inputs, outputs) = audio::list_devices();
                (inputs, outputs, capture::list_cameras())
            });
            cx.spawn(async move |this, cx| {
                let devices = listed.await;
                this.update(cx, |this, cx| {
                    this.devices = Some(devices);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn voice(&self, cx: &gpui::App) -> Option<Entity<Voice>> {
        self.chat.upgrade().map(|chat| chat.read(cx).voice.clone())
    }

    /// Changes the voice settings, which apply to the call at once.
    pub fn set_voice_prefs(
        &mut self,
        change: impl FnOnce(&mut Prefs),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(voice) = self.voice(cx) else {
            return;
        };
        voice.update(cx, |voice, cx| {
            let mut prefs = voice.prefs.clone();
            change(&mut prefs);
            voice.set_prefs(prefs, window, cx)
        });
        cx.notify();
    }

    fn save_push_to_talk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keybind = self.inputs.push_to_talk.read(cx).value().trim().to_string();
        if keybind.is_empty() {
            return self.set_voice_prefs(|p| p.push_to_talk = None, window, cx);
        }
        match ptt::Keybind::parse(&keybind) {
            Ok(_) => self.set_voice_prefs(|p| p.push_to_talk = Some(keybind), window, cx),
            Err(message) => window.push_notification(Notification::error(message), cx),
        }
    }

    fn render_voice(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let prefs = self
            .voice(cx)
            .map(|v| v.read(cx).prefs.clone())
            .unwrap_or_default();
        let Some((inputs, outputs, cameras)) = &self.devices else {
            return div()
                .text_color(theme.muted_foreground)
                .child("Listing devices…")
                .into_any_element();
        };
        /// One choice per device, with the system default first.
        fn choices(
            id: &'static str,
            current: &Option<String>,
            devices: impl Iterator<Item = (String, String)>,
            cx: &Context<SettingsView>,
            set: fn(&mut Prefs, Option<String>),
        ) -> impl IntoElement {
            let (values, labels): (Vec<_>, Vec<_>) =
                std::iter::once((None, "System default".to_string()))
                    .chain(devices.map(|(value, name)| (Some(value), name)))
                    .unzip();
            RadioGroup::vertical(id)
                .flex_none()
                .selected_index(values.iter().position(|value| value == current))
                .children(
                    labels
                        .into_iter()
                        .enumerate()
                        .map(|(ix, name)| Radio::new((id, ix)).label(name)),
                )
                .on_change(cx.listener(move |this, ix: &usize, window, cx| {
                    this.set_voice_prefs(|p| set(p, values[*ix].clone()), window, cx)
                }))
        }
        let names = |list: &Vec<String>| {
            list.iter()
                .map(|n| (n.clone(), n.clone()))
                .collect::<Vec<_>>()
                .into_iter()
        };
        v_flex()
            .gap_3()
            .child(heading("Microphone"))
            .child(choices("voice-input", &prefs.input, names(inputs), cx, |p, v| {
                p.input = v
            }))
            .child(section("Speakers", cx))
            .child(choices("voice-output", &prefs.output, names(outputs), cx, |p, v| {
                p.output = v
            }))
            .when(capture::SUPPORTED, |page| {
                page.child(section("Camera", cx)).child(choices(
                    "voice-camera",
                    &prefs.camera,
                    cameras.iter().map(|c| (c.id.clone(), c.name.clone())),
                    cx,
                    |p, v| p.camera = v,
                ))
            })
            .when(ptt::SUPPORTED, |page| {
                page.child(section("Push to talk", cx))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Hold the key to speak while muted, even with Ripcord in the background. Clear it to turn push to talk off."),
                    )
                    .child(
                        h_flex()
                            .items_end()
                            .gap_2()
                            .child(inline_field("Key, such as Control+Space or F13", &self.inputs.push_to_talk))
                            .child(
                                Button::new("save-push-to-talk")
                                    .primary()
                                    .label("Save key")
                                    .on_click(cx.listener(|this, _, window, cx| this.save_push_to_talk(window, cx))),
                            ),
                    )
            })
            .into_any_element()
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat
            .update(cx, |chat, cx| chat.close_settings(window, cx))
            .ok();
    }

    /// Asks for one image, uploads it as a temporary file, and runs `then`
    /// with it, such as to make it an avatar or a custom emoji.
    pub fn pick_and_upload(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, TempFile, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let Ok(upload) = this.update(cx, |this, cx| {
                let client = this.client.clone();
                let origin = this.origin.clone();
                net::spawn(cx, async move { upload_file(&client, &origin, path).await })
            }) else {
                return;
            };
            let result = upload.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(file) => then(this, file, window, cx),
                Err(message) => window.push_notification(Notification::error(message), cx),
            })
            .ok();
        })
        .detach();
    }

    fn file_url(&self, file: &FileRef) -> String {
        format!("{}{}", self.origin, file.path())
    }

    // Account.

    fn set_image<M>(&mut self, file_id: Option<String>, window: &mut Window, cx: &mut Context<Self>)
    where
        M: ripcord_client::protocol::Method<Params = SetImageParams> + 'static,
        M::Output: Send + 'static,
    {
        call::<M, _>(
            &self.client,
            SetImageParams { file_id },
            window,
            cx,
            |_, _, _, _| {},
        );
    }

    fn upload_image<M>(&mut self, window: &mut Window, cx: &mut Context<Self>)
    where
        M: ripcord_client::protocol::Method<Params = SetImageParams> + 'static,
        M::Output: Send + 'static,
    {
        self.pick_and_upload(window, cx, |this, file, window, cx| {
            this.set_image::<M>(Some(file.id), window, cx)
        });
    }

    fn profile_changes(&self, cx: &gpui::App) -> UpdateProfileParams {
        let name = value(&self.inputs.name, cx);
        let banner = value(&self.inputs.banner, cx);
        UpdateProfileParams {
            name: (!name.is_empty()).then_some(name),
            bio: Some(self.inputs.bio.read(cx).value().trim().to_owned()),
            banner_color: (!banner.is_empty()).then_some(banner),
        }
    }

    fn save_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = self.profile_changes(cx);
        call::<UpdateProfile, _>(&self.client, params, window, cx, |_, _, window, cx| {
            window.push_notification(Notification::success("Profile saved"), cx)
        });
    }

    fn set_status(&mut self, status: PresenceStatus, window: &mut Window, cx: &mut Context<Self>) {
        let params = SetStatusParams {
            status,
            auto: false,
        };
        call::<SetStatus, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    fn change_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = ChangePasswordParams {
            current_password: self.inputs.current_password.read(cx).value().to_string(),
            new_password: self.inputs.new_password.read(cx).value().to_string(),
        };
        call_renewing::<ChangePassword, _>(&self.client, params, window, cx, |this, window, cx| {
            for input in [&this.inputs.current_password, &this.inputs.new_password] {
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
            window.push_notification(Notification::success("Password changed"), cx);
        });
    }

    fn totp_password_and_code(&self, cx: &gpui::App) -> PasswordAndCodeParams {
        PasswordAndCodeParams {
            password: self.inputs.totp_password.read(cx).value().to_string(),
            code: value(&self.inputs.totp_code, cx),
        }
    }

    fn clear_totp_inputs(&self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.inputs.totp_password, &self.inputs.totp_code] {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
    }

    pub fn start_totp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = PasswordParams {
            password: self.inputs.totp_password.read(cx).value().to_string(),
        };
        call::<TotpSetup, _>(
            &self.client,
            params,
            window,
            cx,
            |this, setup, window, cx| {
                this.recovery_codes = setup.recovery_codes.clone();
                this.totp_setup = Some(setup);
                this.clear_totp_inputs(window, cx);
                cx.notify();
            },
        );
    }

    /// The secret of a started enrolment, for tests.
    pub fn totp_secret(&self) -> Option<&str> {
        self.totp_setup.as_ref().map(|s| s.secret.as_str())
    }

    pub fn totp_enabled(&self) -> bool {
        self.totp_enabled
    }

    pub fn confirm_totp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = &self.totp_setup else {
            return;
        };
        let params = TotpConfirmParams {
            setup_token: setup.setup_token.clone(),
            code: value(&self.inputs.totp_code, cx),
        };
        call_renewing::<TotpConfirm, _>(&self.client, params, window, cx, |this, window, cx| {
            this.totp_enabled = true;
            this.totp_setup = None;
            this.clear_totp_inputs(window, cx);
            window.push_notification(Notification::success("Two-factor sign-in is on"), cx);
            cx.notify();
        });
    }

    fn disable_totp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = self.totp_password_and_code(cx);
        call_renewing::<TotpDisable, _>(&self.client, params, window, cx, |this, window, cx| {
            this.totp_enabled = false;
            this.recovery_codes.clear();
            this.clear_totp_inputs(window, cx);
            cx.notify();
        });
    }

    fn regenerate_codes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = self.totp_password_and_code(cx);
        call::<TotpRegenerateRecoveryCodes, _>(
            &self.client,
            params,
            window,
            cx,
            |this, codes, window, cx| {
                this.recovery_codes = codes.recovery_codes;
                this.clear_totp_inputs(window, cx);
                cx.notify();
            },
        );
    }

    // Server.

    fn save_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = self.inputs.server_password.read(cx).value().to_string();
        let params = UpdateServerSettingsParams {
            name: Some(value(&self.inputs.server_name, cx)),
            description: Some(
                self.inputs
                    .server_description
                    .read(cx)
                    .value()
                    .trim()
                    .to_owned(),
            ),
            password: (!password.is_empty()).then_some(password),
            allow_new_users: None,
        };
        call::<UpdateServerSettings, _>(&self.client, params, window, cx, |this, _, window, cx| {
            this.inputs
                .server_password
                .update(cx, |i, cx| i.set_value("", window, cx));
            window.push_notification(Notification::success("Server settings saved"), cx);
        });
    }

    fn update_server(
        &mut self,
        params: UpdateServerSettingsParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        call::<UpdateServerSettings, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    fn claim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = ClaimOwnershipParams {
            token: value(&self.inputs.claim_token, cx),
        };
        call::<ClaimOwnership, _>(
            &self.client,
            params,
            window,
            cx,
            notify_done("You are now an owner"),
        );
    }

    // Channels and categories.

    /// Categories by position, each with its channels by position. Channels
    /// without a category come first, under `None`.
    fn channel_tree(&self) -> Vec<(Option<i64>, Vec<i64>)> {
        let mut categories: Vec<_> = self.state.categories.values().collect();
        categories.sort_by_key(|c| (c.position, c.id));
        std::iter::once(None)
            .chain(categories.iter().map(|c| Some(c.id)))
            .map(|category| {
                let channels: Vec<i64> = self
                    .state
                    .visible_channels()
                    .into_iter()
                    .filter(|c| c.category_id == category)
                    .map(|c| c.id)
                    .collect();
                (category, channels)
            })
            .filter(|(category, channels)| category.is_some() || !channels.is_empty())
            .collect()
    }

    pub fn create_category(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = CreateCategoryParams {
            name: value(&self.inputs.new_name, cx),
        };
        call::<CreateCategory, _>(&self.client, params, window, cx, |this, _, window, cx| {
            this.inputs
                .new_name
                .update(cx, |i, cx| i.set_value("", window, cx));
        });
    }

    fn rename_category(&mut self, category_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = UpdateCategoryParams {
            category_id,
            name: value(&self.inputs.new_name, cx),
        };
        call::<UpdateCategory, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    fn delete_category(&mut self, category_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = CategoryIdParams { category_id };
        call::<DeleteCategory, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    /// Moves a category one place up (`-1`) or down (`1`).
    fn move_category(
        &mut self,
        category_id: i64,
        by: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut ids: Vec<i64> = self
            .channel_tree()
            .into_iter()
            .filter_map(|(c, _)| c)
            .collect();
        if !swap_with_neighbour(&mut ids, category_id, by) {
            return;
        }
        let params = ReorderCategoriesParams { category_ids: ids };
        call::<ReorderCategories, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    pub fn create_channel(
        &mut self,
        category_id: i64,
        kind: ChannelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let params = CreateChannelParams {
            kind,
            name: value(&self.inputs.new_name, cx),
            category_id,
        };
        call::<CreateChannel, _>(
            &self.client,
            params,
            window,
            cx,
            |this, channel, window, cx| {
                this.inputs
                    .new_name
                    .update(cx, |i, cx| i.set_value("", window, cx));
                this.edit_channel(channel.id, window, cx);
            },
        );
    }

    pub fn edit_channel(&mut self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.state.channels.get(&channel_id) else {
            return;
        };
        let (name, topic) = (
            channel.name.clone(),
            channel.topic.clone().unwrap_or_default(),
        );
        self.inputs
            .channel_name
            .update(cx, |i, cx| i.set_value(name, window, cx));
        self.inputs
            .channel_topic
            .update(cx, |i, cx| i.set_value(topic, window, cx));
        self.channel = Some(channel_id);
        self.overrides.clear();
        self.load_overrides(window, cx);
        cx.notify();
    }

    fn load_overrides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel_id) = self.channel else {
            return;
        };
        if !self
            .state
            .has_permission(Permission::ManageChannelPermissions)
        {
            return;
        }
        let params = ChannelIdParams { channel_id };
        call::<GetChannelOverrides, _>(
            &self.client,
            params,
            window,
            cx,
            move |this, overrides, _, cx| {
                if this.channel == Some(channel_id) {
                    this.overrides = overrides;
                    cx.notify();
                }
            },
        );
    }

    pub fn update_channel(
        &mut self,
        params: UpdateChannelParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        call::<UpdateChannel, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    fn save_channel(&mut self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = UpdateChannelParams {
            channel_id,
            name: Some(value(&self.inputs.channel_name, cx)),
            topic: Some(value(&self.inputs.channel_topic, cx)),
            ..Default::default()
        };
        call::<UpdateChannel, _>(&self.client, params, window, cx, |_, _, window, cx| {
            window.push_notification(Notification::success("Channel saved"), cx)
        });
    }

    fn delete_channel(&mut self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = ChannelIdParams { channel_id };
        call::<DeleteChannel, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    fn move_channel(
        &mut self,
        channel_id: i64,
        by: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((Some(category_id), mut ids)) = self
            .channel_tree()
            .into_iter()
            .find(|(_, ids)| ids.contains(&channel_id))
        else {
            return;
        };
        if !swap_with_neighbour(&mut ids, channel_id, by) {
            return;
        }
        let params = ReorderChannelsParams {
            category_id,
            channel_ids: ids,
        };
        call::<ReorderChannels, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    /// Sets the override for a role or user in the edited channel.
    pub fn set_override(
        &mut self,
        subject: ChannelOverrideSubject,
        permissions: Vec<ChannelPermission>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let params = SetChannelOverrideParams {
            subject,
            permissions,
        };
        call::<SetChannelOverride, _>(&self.client, params, window, cx, |this, _, window, cx| {
            this.load_overrides(window, cx)
        });
    }

    fn delete_override(
        &mut self,
        subject: ChannelOverrideSubject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        call::<DeleteChannelOverride, _>(
            &self.client,
            subject,
            window,
            cx,
            |this, _, window, cx| this.load_overrides(window, cx),
        );
    }

    fn add_user_override(&mut self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let name = value(&self.inputs.override_user, cx).to_lowercase();
        let Some(user_id) = self
            .state
            .members
            .values()
            .find(|m| m.name.to_lowercase() == name)
            .map(|m| m.id)
        else {
            window.push_notification(Notification::error("No member has that name"), cx);
            return;
        };
        self.inputs
            .override_user
            .update(cx, |i, cx| i.set_value("", window, cx));
        let subject = ChannelOverrideSubject {
            channel_id,
            role_id: None,
            user_id: Some(user_id),
        };
        self.set_override(subject, ChannelPermission::ALL.to_vec(), window, cx);
    }

    // Roles.

    pub fn edit_role(&mut self, role_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(role) = self.state.roles.get(&role_id) else {
            return;
        };
        let (name, color) = (role.name.clone(), role.color.clone());
        self.role_permissions = role.permissions.clone();
        self.inputs
            .role_name
            .update(cx, |i, cx| i.set_value(name, window, cx));
        self.inputs
            .role_color
            .update(cx, |i, cx| i.set_value(color, window, cx));
        self.role = Some(role_id);
        cx.notify();
    }

    fn create_role(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        call::<CreateRole, _>(
            &self.client,
            Empty {},
            window,
            cx,
            |this, role, window, cx| this.edit_role(role.id, window, cx),
        );
    }

    pub fn toggle_role_permission(
        &mut self,
        permission: Permission,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        self.role_permissions.retain(|p| *p != permission);
        if on {
            self.role_permissions.push(permission);
        }
        cx.notify();
    }

    pub fn save_role(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(role_id) = self.role else {
            return;
        };
        let params = UpdateRoleParams {
            role_id,
            name: value(&self.inputs.role_name, cx),
            color: value(&self.inputs.role_color, cx),
            permissions: self.role_permissions.clone(),
        };
        call::<UpdateRole, _>(&self.client, params, window, cx, |_, _, window, cx| {
            window.push_notification(Notification::success("Role saved"), cx)
        });
    }

    fn set_default_role(&mut self, role_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = RoleIdParams { role_id };
        call::<SetDefaultRole, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    fn delete_role(&mut self, role_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = RoleIdParams { role_id };
        call::<DeleteRole, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    // Emoji.

    fn create_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = value(&self.inputs.emoji_name, cx);
        if name.is_empty() {
            window.push_notification(Notification::error("Name the emoji first"), cx);
            return;
        }
        self.pick_and_upload(window, cx, move |this, file, window, cx| {
            let params = CreateEmojiParams {
                file_id: file.id,
                name,
            };
            call::<CreateEmoji, _>(&this.client, params, window, cx, |this, _, window, cx| {
                this.inputs
                    .emoji_name
                    .update(cx, |i, cx| i.set_value("", window, cx));
            });
        });
    }

    fn rename_emoji(&mut self, emoji_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let name = value(&self.inputs.emoji_name, cx);
        if name.is_empty() {
            window.push_notification(Notification::error("Type the new name first"), cx);
            return;
        }
        let params = RenameEmojiParams { emoji_id, name };
        call::<RenameEmoji, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    fn delete_emoji(&mut self, emoji_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = EmojiIdParams { emoji_id };
        call::<DeleteEmoji, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    // Invites.

    pub fn create_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let uses = value(&self.inputs.invite_uses, cx);
        let max_uses = match uses.parse::<i64>() {
            Ok(n) => Some(n),
            Err(_) if uses.is_empty() => None,
            Err(_) => {
                window.push_notification(Notification::error("Uses must be a number"), cx);
                return;
            }
        };
        let params = CreateInviteParams {
            max_uses,
            ..Default::default()
        };
        call::<CreateInvite, _>(
            &self.client,
            params,
            window,
            cx,
            |this, invite, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(invite.code.clone()));
                window.push_notification(Notification::success("Invite created and copied"), cx);
                this.invites.push(invite);
                cx.notify();
            },
        );
    }

    fn delete_invite(&mut self, invite_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = InviteIdParams { invite_id };
        call::<DeleteInvite, _>(&self.client, params, window, cx, move |this, _, _, cx| {
            this.invites.retain(|i| i.id != invite_id);
            cx.notify();
        });
    }
}

/// Swaps `id` with its neighbour `by` places away; false at either end.
fn swap_with_neighbour(ids: &mut [i64], id: i64, by: isize) -> bool {
    let Some(ix) = ids.iter().position(|x| *x == id) else {
        return false;
    };
    let Some(other) = ix.checked_add_signed(by).filter(|o| *o < ids.len()) else {
        return false;
    };
    ids.swap(ix, other);
    true
}

impl SettingsView {
    fn render_account(&self, stacked: bool, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let me = self.state.my_member();
        let status = me.map(|m| m.status);
        let status_button = |id: &'static str, label: &'static str, value: PresenceStatus| {
            Button::new(id)
                .ghost()
                .toggled(status == Some(value))
                .label(label)
                .when(status == Some(value), |b| b.bg(theme.accent))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.set_status(value, window, cx)),
                )
        };
        let totp = if self.totp_enabled {
            v_flex()
                .gap_2()
                .child(div().text_sm().child("Two-factor sign-in is on."))
                .child(field("Password", &self.inputs.totp_password))
                .child(field("Authenticator code", &self.inputs.totp_code))
                .child(
                    h_flex()
                        .justify_end()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("regenerate-codes")
                                .outline()
                                .label("New recovery codes")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.regenerate_codes(window, cx)
                                })),
                        )
                        .child(
                            Button::new("disable-totp")
                                .danger()
                                .label("Turn off 2FA")
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.disable_totp(window, cx)
                                    }),
                                ),
                        ),
                )
        } else if let Some(setup) = &self.totp_setup {
            v_flex()
                .gap_2()
                .child(div().text_sm().child(
                    "Add this secret to your authenticator app, then enter the code it shows.",
                ))
                .child(
                    div()
                        .id("totp-secret")
                        .aria_label("Authenticator secret")
                        .p_2()
                        .rounded_md()
                        .bg(theme.muted)
                        .font_family("Menlo")
                        .child(setup.secret.clone()),
                )
                .child(field("Authenticator code", &self.inputs.totp_code))
                .child(
                    Button::new("confirm-totp")
                        .self_end()
                        .primary()
                        .label("Turn on 2FA")
                        .on_click(cx.listener(|this, _, window, cx| this.confirm_totp(window, cx))),
                )
        } else {
            v_flex()
                .gap_2()
                .child(field("Password", &self.inputs.totp_password))
                .child(
                    Button::new("start-totp")
                        .self_end()
                        .outline()
                        .label("Set up two-factor sign-in")
                        .on_click(cx.listener(|this, _, window, cx| this.start_totp(window, cx))),
                )
        };
        let changes = self.profile_changes(cx);
        let dirty = me.is_some_and(|m| {
            changes.name.as_deref() != Some(m.name.as_str())
                || changes.bio.as_deref().unwrap_or_default()
                    != m.bio.as_deref().unwrap_or_default()
                || changes.banner_color != m.banner_color
        });
        let colour = changes.banner_color.as_deref().and_then(crate::parse_color);
        // An omitted colour keeps the saved colour on the server.
        let invalid_colour = colour.is_none()
            && (changes.banner_color.is_some() || me.is_some_and(|m| m.banner_color.is_some()));
        let editor = v_flex()
            .min_w_0()
            .gap_3()
            .when(!stacked, |el| el.flex_1().gap_4())
            .child(heading("Profile"))
            .when_some(self.editing_image, |el, image| {
                el.child(
                    v_flex()
                        .gap_2()
                        .when(image == "avatar", |el| {
                            el.child(self.image_row(
                                "avatar",
                                me.and_then(|m| m.avatar.as_ref()),
                                cx,
                                Self::upload_image::<SetAvatar>,
                                |this, window, cx| this.set_image::<SetAvatar>(None, window, cx),
                            ))
                        })
                        .when(image == "banner", |el| {
                            el.child(self.image_row(
                                "banner",
                                me.and_then(|m| m.banner.as_ref()),
                                cx,
                                Self::upload_image::<SetBanner>,
                                |this, window, cx| this.set_image::<SetBanner>(None, window, cx),
                            ))
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Image uploads and removals apply immediately."),
                        ),
                )
            })
            .when(
                self.editing_image == Some("banner") || invalid_colour,
                |el| {
                    el.child(labelled_input(
                        "Banner colour",
                        Input::new(&self.inputs.banner)
                            .aria_label("Banner colour")
                            .when_some(colour, |input, color| {
                                input.suffix(
                                    div()
                                        .size(px(18.))
                                        .rounded_sm()
                                        .bg(color)
                                        .border_1()
                                        .border_color(theme.border),
                                )
                            }),
                    ))
                    .when(invalid_colour, |el| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(theme.danger)
                                .child("Use a hex colour like #5865f2."),
                        )
                    })
                },
            )
            .child(field("Display name", &self.inputs.name))
            .child(labelled_input(
                "About me",
                Textarea::new(&self.inputs.bio).aria_label("About me"),
            ))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        v_flex().text_sm().child("Status").child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Updates immediately"),
                        ),
                    )
                    .child(
                        h_flex()
                            .id("status")
                            .role(gpui::Role::Group)
                            .aria_label("Status")
                            .rounded_lg()
                            .p_0p5()
                            .bg(theme.sidebar)
                            .child(status_button(
                                "status-online",
                                "Online",
                                PresenceStatus::Online,
                            ))
                            .child(status_button("status-away", "Away", PresenceStatus::Away)),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-profile")
                            .outline()
                            .min_w(px(84.))
                            .label("Cancel")
                            .debug_selector(|| "cancel-profile".into())
                            .disabled(!dirty)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.focus.focus(window, cx);
                                this.inputs.reset_profile(&this.state, window, cx);
                                this.editing_image = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("save-profile")
                            .primary()
                            .min_w(px(102.))
                            .label("Save profile")
                            .disabled(!dirty || invalid_colour || changes.name.is_none())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_profile(window, cx)),
                            ),
                    ),
            );
        let preview = me.map(|member| {
            let mut preview = member.clone();
            if let Some(name) = changes.name {
                preview.name = name;
            }
            preview.bio = changes.bio;
            preview.banner_color = changes.banner_color.or(preview.banner_color);
            let card = if stacked {
                profile_cover(&preview, &self.origin, cx).pb_2().child(
                    div()
                        .absolute()
                        .left(px(96.))
                        .right_3()
                        .top(px(94.))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(preview.name.clone()),
                )
            } else {
                profile_card(&preview, &self.state, &self.origin, cx)
            };
            let edit = |image: &'static str| {
                Button::new(image)
                    .absolute()
                    .small()
                    .ghost()
                    .bg(theme.sidebar.opacity(0.9))
                    .toggled(self.editing_image == Some(image))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.editing_image = (this.editing_image != Some(image)).then_some(image);
                        cx.notify();
                    }))
            };
            card.relative()
                .child(
                    edit("avatar")
                        .size(px(28.))
                        .rounded_full()
                        .left(px(58.))
                        .top(px(94.))
                        .icon(IconName::Camera)
                        .accessibility_label("Edit avatar")
                        .tooltip("Edit avatar"),
                )
                .child(
                    edit("banner")
                        .top_2p5()
                        .right_2p5()
                        .icon(IconName::Image)
                        .label("Banner"),
                )
        });
        v_flex()
            .gap_3()
            .child(if stacked {
                v_flex().gap_3().children(preview).child(editor)
            } else {
                h_flex()
                    .items_start()
                    .gap_6()
                    .child(editor)
                    .children(preview)
            })
            .child(section("Password", cx))
            .child(
                h_flex()
                    .gap_3()
                    .child(inline_field(
                        "Current password",
                        &self.inputs.current_password,
                    ))
                    .child(inline_field("New password", &self.inputs.new_password)),
            )
            .child(
                Button::new("change-password")
                    .self_end()
                    .outline()
                    .label("Change password")
                    .on_click(cx.listener(|this, _, window, cx| this.change_password(window, cx))),
            )
            .child(section("Two-factor sign-in", cx))
            .child(totp)
            .when(!self.recovery_codes.is_empty(), |el| {
                el.child(
                    div().text_sm().text_color(theme.warning).child(
                        "Recovery codes, shown once. Each signs in once in place of a code.",
                    ),
                )
                .child(
                    div()
                        .id("recovery-codes")
                        .aria_label("Recovery codes")
                        .p_2()
                        .rounded_md()
                        .bg(theme.muted)
                        .font_family("Menlo")
                        .child(self.recovery_codes.join("  ")),
                )
            })
            .child(section("Session", cx))
            .child(
                Button::new("sign-out")
                    .self_start()
                    .danger()
                    .label("Sign out")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat.update(cx, |chat, cx| chat.sign_out(cx)).ok();
                    })),
            )
            .into_any_element()
    }

    fn render_server(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let can_manage = self.state.has_permission(Permission::ManageSettings);
        let server = &self.state.server;
        let allow_new_users = server.allow_new_users;
        let dirty = value(&self.inputs.server_name, cx) != server.name
            || self.inputs.server_description.read(cx).value().trim()
                != server.description.as_deref().unwrap_or_default()
            || !self.inputs.server_password.read(cx).value().is_empty();
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(heading(server.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Version {}", server.version)),
                    ),
            )
            .when_some(server.description.clone(), |el, d| {
                el.child(div().text_sm().child(d))
            })
            .when(can_manage, |el| {
                el.child(section("Server settings", cx))
                    .child(self.image_row(
                        "logo",
                        server.logo.as_ref(),
                        cx,
                        Self::upload_image::<SetServerLogo>,
                        |this, window, cx| this.set_image::<SetServerLogo>(None, window, cx),
                    ))
                    .child(field("Server name", &self.inputs.server_name))
                    .child(labelled_input(
                        "Description",
                        Textarea::new(&self.inputs.server_description).aria_label("Description"),
                    ))
                    .child(field(
                        "Join password (leave empty to keep)",
                        &self.inputs.server_password,
                    ))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("cancel-server")
                                    .outline()
                                    .min_w(px(84.))
                                    .label("Cancel")
                                    .disabled(!dirty)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.inputs.reset_server(&this.state, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("save-server")
                                    .primary()
                                    .label("Save changes")
                                    .disabled(!dirty)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_server(window, cx)
                                    })),
                            ),
                    )
                    .child(section("Access", cx))
                    .child(
                        Checkbox::new("allow-new-users")
                            .label("Anyone can register without an invite")
                            .checked(allow_new_users)
                            .on_click(cx.listener(|this, checked: &bool, window, cx| {
                                let params = UpdateServerSettingsParams {
                                    allow_new_users: Some(*checked),
                                    ..Default::default()
                                };
                                this.update_server(params, window, cx)
                            })),
                    )
                    .when(server.has_password, |el| {
                        el.child(
                            Button::new("remove-join-password")
                                .self_start()
                                .outline()
                                .label("Remove join password")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let params = UpdateServerSettingsParams {
                                        password: Some(String::new()),
                                        ..Default::default()
                                    };
                                    this.update_server(params, window, cx)
                                })),
                        )
                    })
            })
            .when(!self.state.is_owner(), |el| {
                el.child(section("Claim ownership", cx))
                    .child(field("Secret token", &self.inputs.claim_token))
                    .child(
                        Button::new("claim")
                            .self_end()
                            .outline()
                            .label("Claim")
                            .on_click(cx.listener(|this, _, window, cx| this.claim(window, cx))),
                    )
            })
            .into_any_element()
    }

    fn render_channels(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let s = &self.state;
        let manage_categories = s.has_permission(Permission::ManageCategories);
        let manage_channels = s.has_permission(Permission::ManageChannels);
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        for (category, channels) in self.channel_tree() {
            if let Some(category_id) = category {
                let name = s
                    .categories
                    .get(&category_id)
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
                rows.push(
                    h_flex()
                        .id(("admin-category", category_id as u64))
                        .flex_wrap()
                        .pt_2()
                        .child(
                            div()
                                .w_full()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .when(manage_categories, |el| {
                            el.child(small_button(
                                ("cat-up", category_id),
                                "↑",
                                cx,
                                move |this, window, cx| {
                                    this.move_category(category_id, -1, window, cx)
                                },
                            ))
                            .child(small_button(
                                ("cat-down", category_id),
                                "↓",
                                cx,
                                move |this, window, cx| {
                                    this.move_category(category_id, 1, window, cx)
                                },
                            ))
                            .child(small_button(
                                ("cat-rename", category_id),
                                "Rename",
                                cx,
                                move |this, window, cx| {
                                    this.rename_category(category_id, window, cx)
                                },
                            ))
                            .child(small_button(
                                ("cat-delete", category_id),
                                "Delete",
                                cx,
                                move |this, window, cx| {
                                    this.delete_category(category_id, window, cx)
                                },
                            ))
                        })
                        .when(manage_channels, |el| {
                            el.child(small_button(
                                ("new-text", category_id),
                                "+ Text",
                                cx,
                                move |this, window, cx| {
                                    this.create_channel(category_id, ChannelKind::Text, window, cx)
                                },
                            ))
                            .child(small_button(
                                ("new-voice", category_id),
                                "+ Voice",
                                cx,
                                move |this, window, cx| {
                                    this.create_channel(category_id, ChannelKind::Voice, window, cx)
                                },
                            ))
                        })
                        .into_any_element(),
                );
            }
            for channel_id in channels {
                let Some(channel) = s.channels.get(&channel_id) else {
                    continue;
                };
                let selected = self.channel == Some(channel_id);
                let (icon, kind) = if channel.kind == ChannelKind::Text {
                    (gpui_kit_assets::IconName::Hash, "Text")
                } else {
                    (gpui_kit_assets::IconName::Volume2, "Voice")
                };
                rows.push(
                    h_flex()
                        .id(("admin-channel", channel_id as u64))
                        .role(gpui::Role::ListItem)
                        .aria_label(SharedString::from(format!(
                            "{kind} channel {}",
                            channel.name
                        )))
                        .aria_selected(selected)
                        .gap_1()
                        .pl_3()
                        .rounded_md()
                        .when(selected, |el| el.bg(theme.accent))
                        .when(!selected, |el| el.hover(|style| style.bg(theme.secondary)))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .text_sm()
                                .cursor_pointer()
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.edit_channel(channel_id, window, cx)
                                    }),
                                )
                                .child(icon)
                                .child(div().truncate().child(channel.name.clone()))
                                .when(channel.private, |el| {
                                    el.child(gpui_kit_assets::IconName::Lock)
                                }),
                        )
                        .when(manage_channels && channel.category_id.is_some(), |el| {
                            el.child(small_button(
                                ("ch-up", channel_id),
                                "↑",
                                cx,
                                move |this, window, cx| {
                                    this.move_channel(channel_id, -1, window, cx)
                                },
                            ))
                            .child(small_button(
                                ("ch-down", channel_id),
                                "↓",
                                cx,
                                move |this, window, cx| {
                                    this.move_channel(channel_id, 1, window, cx)
                                },
                            ))
                        })
                        .into_any_element(),
                );
            }
        }
        h_flex()
            .items_start()
            .flex_wrap()
            .gap_4()
            .child(
                v_flex()
                    .w(px(320.))
                    .max_w_full()
                    .gap_1()
                    .child(heading("Channels"))
                    .child(field(
                        "Name for a new channel or category",
                        &self.inputs.new_name,
                    ))
                    .when(manage_categories, |el| {
                        el.child(
                            Button::new("create-category")
                                .outline()
                                .label("Create category")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.create_category(window, cx)
                                })),
                        )
                    })
                    .child(
                        v_flex()
                            .id("admin-channels")
                            .role(gpui::Role::List)
                            .aria_label("Channels")
                            .children(rows),
                    ),
            )
            .when_some(self.channel, |el, channel_id| {
                el.child(self.render_channel_editor(channel_id, cx))
            })
            .into_any_element()
    }

    fn render_channel_editor(&self, channel_id: i64, cx: &Context<Self>) -> gpui::AnyElement {
        let s = &self.state;
        let Some(channel) = s.channels.get(&channel_id) else {
            return div().into_any_element();
        };
        let private = channel.private;
        let manage_channels = s.has_permission(Permission::ManageChannels);
        let manage_overrides = s.has_permission(Permission::ManageChannelPermissions);
        let mut roles: Vec<_> = s.roles.values().filter(|r| r.id != OWNER_ROLE_ID).collect();
        roles.sort_by_key(|r| r.id);
        let overrides = self.overrides.clone();
        let override_rows = overrides.into_iter().map(|o| {
            let subject = ChannelOverrideSubject {
                channel_id,
                role_id: o.role_id,
                user_id: o.user_id,
            };
            let name = match (o.role_id, o.user_id) {
                (Some(id), _) => s.roles.get(&id).map(|r| format!("Role {}", r.name)),
                (_, Some(id)) => s.members.get(&id).map(|m| format!("User {}", m.name)),
                _ => None,
            }
            .unwrap_or_else(|| "Unknown".into());
            let key = o.role_id.map_or(o.user_id.unwrap_or(0) * 2, |r| r * 2 + 1);
            let allowed = o.permissions.clone();
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(name))
                        .child(small_button(
                            ("override-delete", key),
                            "Remove",
                            cx,
                            move |this, window, cx| this.delete_override(subject, window, cx),
                        )),
                )
                .child(h_flex().flex_wrap().gap_3().children(
                    ChannelPermission::ALL.into_iter().map(|p| {
                        let on = allowed.contains(&p);
                        let allowed = allowed.clone();
                        Checkbox::new(SharedString::from(format!("override-{key}-{p:?}")))
                            .label(channel_permission_label(p))
                            .checked(on)
                            .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                                let mut next: Vec<_> =
                                    allowed.iter().copied().filter(|x| *x != p).collect();
                                if *checked {
                                    next.push(p);
                                }
                                this.set_override(subject, next, window, cx)
                            }))
                    }),
                ))
        });
        v_flex()
            .flex_1()
            .min_w(px(320.))
            .gap_2()
            .child(heading(format!("Edit #{}", channel.name)))
            .when(manage_channels, |el| {
                el.child(field("Name", &self.inputs.channel_name))
                    .child(field("Topic", &self.inputs.channel_topic))
                    .child(
                        Checkbox::new("channel-private")
                            .label("Private: only roles and users with an override can see it")
                            .checked(private)
                            .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                                let params = UpdateChannelParams {
                                    channel_id,
                                    private: Some(*checked),
                                    ..Default::default()
                                };
                                this.update_channel(params, window, cx)
                            })),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                Button::new("delete-channel")
                                    .danger()
                                    .label("Delete channel")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.delete_channel(channel_id, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("save-channel")
                                    .primary()
                                    .label("Save channel")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.save_channel(channel_id, window, cx)
                                    })),
                            ),
                    )
            })
            .when(manage_overrides, |el| {
                el.child(heading("Permission overrides"))
                    .children(override_rows)
                    .child(div().text_sm().child("Add an override for a role:"))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .children(roles.into_iter().map(|role| {
                                let subject = ChannelOverrideSubject {
                                    channel_id,
                                    role_id: Some(role.id),
                                    user_id: None,
                                };
                                small_button(
                                    ("override-role", role.id),
                                    &role.name,
                                    cx,
                                    move |this, window, cx| {
                                        this.set_override(
                                            subject,
                                            ChannelPermission::ALL.to_vec(),
                                            window,
                                            cx,
                                        )
                                    },
                                )
                            })),
                    )
                    .child(field(
                        "Add an override for a user",
                        &self.inputs.override_user,
                    ))
                    .child(
                        Button::new("add-user-override")
                            .outline()
                            .label("Add user override")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.add_user_override(channel_id, window, cx)
                            })),
                    )
            })
            .into_any_element()
    }

    fn render_roles(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let mut roles: Vec<_> = self.state.roles.values().collect();
        roles.sort_by_key(|r| r.id);
        let list = roles.iter().map(|role| {
            let id = role.id;
            let selected = self.role == Some(id);
            h_flex()
                .id(("admin-role", id as u64))
                .role(gpui::Role::ListItem)
                .aria_label(SharedString::from(role.name.clone()))
                .aria_selected(selected)
                .gap_2()
                .p_1()
                .rounded_md()
                .cursor_pointer()
                .when(selected, |el| el.bg(theme.accent))
                .when(!selected, |el| el.hover(|style| style.bg(theme.secondary)))
                .on_click(cx.listener(move |this, _, window, cx| this.edit_role(id, window, cx)))
                .child(role_tag(&role.name, &role.color))
                .when(role.is_default, |el| {
                    el.child(div().text_xs().child("default"))
                })
        });
        let editor = self
            .role
            .and_then(|id| self.state.roles.get(&id))
            .map(|role| {
                let id = role.id;
                let deletable = !role.is_persistent && !role.is_default;
                let is_default = role.is_default;
                v_flex()
                    .flex_1()
                    .min_w(px(320.))
                    .gap_2()
                    .child(heading(format!("Edit {}", role.name)))
                    .child(field("Name", &self.inputs.role_name))
                    .child(field("Colour", &self.inputs.role_color))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Permissions"),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .children(Permission::ALL.into_iter().map(|p| {
                                Checkbox::new(SharedString::from(format!("perm-{}", p.as_str())))
                                    .label(permission_label(p.as_str()))
                                    .checked(
                                        id == OWNER_ROLE_ID || self.role_permissions.contains(&p),
                                    )
                                    // Nobody grants a permission they lack.
                                    .disabled(!self.state.has_permission(p))
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        this.toggle_role_permission(p, *checked, cx)
                                    }))
                            })),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .justify_end()
                            .gap_2()
                            .when(deletable, |el| {
                                el.child(
                                    Button::new("delete-role")
                                        .danger()
                                        .label("Delete role")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.delete_role(id, window, cx)
                                        })),
                                )
                            })
                            .child(div().flex_1())
                            .when(!is_default && id != OWNER_ROLE_ID, |el| {
                                el.child(
                                    Button::new("default-role")
                                        .outline()
                                        .label("Make default")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.set_default_role(id, window, cx)
                                        })),
                                )
                            })
                            .child(
                                Button::new("save-role")
                                    .primary()
                                    .label("Save role")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_role(window, cx)
                                    })),
                            ),
                    )
            });
        h_flex()
            .items_start()
            .flex_wrap()
            .gap_4()
            .child(
                v_flex()
                    .w(px(240.))
                    .gap_1()
                    .child(heading("Roles"))
                    .child(
                        Button::new("create-role")
                            .outline()
                            .label("Create role")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.create_role(window, cx)),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("admin-roles")
                            .role(gpui::Role::List)
                            .aria_label("Roles")
                            .children(list),
                    ),
            )
            .children(editor)
            .into_any_element()
    }

    fn render_invites(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let rows = self.invites.iter().map(|invite| {
            let id = invite.id;
            let uses = match invite.max_uses {
                Some(max) if max > 0 => format!("{} of {max} uses", invite.uses),
                _ => format!("{} uses", invite.uses),
            };
            let creator = self
                .state
                .members
                .get(&invite.creator_id)
                .map_or_else(String::new, |m| m.name.clone());
            h_flex()
                .id(("invite", id as u64))
                .gap_3()
                .child(
                    div()
                        .w(px(240.))
                        .whitespace_nowrap()
                        .font_family("Menlo")
                        .child(invite.code.clone()),
                )
                .child(div().w(px(120.)).text_sm().child(uses))
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format!("by {creator}, {}", local_date(invite.created_at))),
                )
                .child(small_button(
                    ("invite-delete", id),
                    "Delete",
                    cx,
                    move |this, window, cx| this.delete_invite(id, window, cx),
                ))
        });
        v_flex()
            .gap_2()
            .child(heading("Invites"))
            .child(field(
                "Uses (empty for unlimited)",
                &self.inputs.invite_uses,
            ))
            .child(
                Button::new("create-invite")
                    .self_end()
                    .primary()
                    .label("Create invite")
                    .on_click(cx.listener(|this, _, window, cx| this.create_invite(window, cx))),
            )
            .children(rows)
            .into_any_element()
    }
}

impl SettingsView {
    /// An image setting: its current picture, Upload, and Remove when set.
    fn image_row(
        &self,
        id: &'static str,
        current: Option<&FileRef>,
        cx: &Context<Self>,
        upload: fn(&mut Self, &mut Window, &mut Context<Self>),
        remove: fn(&mut Self, &mut Window, &mut Context<Self>),
    ) -> impl IntoElement {
        let action = if current.is_some() {
            "Replace"
        } else {
            "Upload"
        };
        h_flex()
            .gap_1()
            .when_some(
                current.filter(|_| !matches!(id, "avatar" | "banner")),
                |row, file| {
                    row.child(
                        img(self.file_url(file))
                            .flex_none()
                            .size(px(32.))
                            .rounded_md()
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                },
            )
            .child(
                Button::new(SharedString::from(format!("upload-{id}")))
                    .outline()
                    .label(format!("{action} {id}"))
                    .on_click(cx.listener(move |this, _, window, cx| upload(this, window, cx))),
            )
            .when(current.is_some(), |el| {
                el.child(
                    Button::new(SharedString::from(format!("remove-{id}")))
                        .ghost()
                        .accessibility_label(format!("Remove {id}"))
                        .label("Remove")
                        .on_click(cx.listener(move |this, _, window, cx| remove(this, window, cx))),
                )
            })
    }

    fn render_emoji(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let mut emojis: Vec<_> = self.state.emojis.values().collect();
        emojis.sort_by(|a, b| a.name.cmp(&b.name));
        let rows = emojis.into_iter().map(|emoji| {
            let id = emoji.id;
            let creator = self
                .state
                .members
                .get(&emoji.user_id)
                .map_or_else(String::new, |m| m.name.clone());
            h_flex()
                .id(("emoji", id as u64))
                .role(gpui::Role::ListItem)
                .aria_label(SharedString::from(format!(":{}:", emoji.name)))
                .gap_3()
                .child(img(self.file_url(&emoji.file)).flex_none().size(px(32.)))
                .child(
                    div()
                        .w(px(240.))
                        .font_family("Menlo")
                        .child(format!(":{}:", emoji.name)),
                )
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format!("by {creator}, {}", local_date(emoji.created_at))),
                )
                .child(small_button(
                    ("emoji-rename", id),
                    "Rename",
                    cx,
                    move |this, window, cx| this.rename_emoji(id, window, cx),
                ))
                .child(small_button(
                    ("emoji-delete", id),
                    "Delete",
                    cx,
                    move |this, window, cx| this.delete_emoji(id, window, cx),
                ))
        });
        v_flex()
            .gap_2()
            .child(heading("Custom emoji"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Type a name, then upload an image to add it. Rename gives an emoji the name typed here."),
            )
            .child(field("Name: 2 to 32 of a-z, 0-9 and _", &self.inputs.emoji_name))
            .child(
                Button::new("create-emoji")
                    .self_end()
                    .primary()
                    .label("Upload emoji")
                    .on_click(cx.listener(|this, _, window, cx| this.create_emoji(window, cx))),
            )
            .child(
                v_flex()
                    .id("emoji-list")
                    .role(gpui::Role::List)
                    .aria_label("Custom emoji")
                    .gap_2()
                    .children(rows),
            )
            .into_any_element()
    }
}

fn small_button(
    id: (&'static str, i64),
    label: &str,
    cx: &Context<SettingsView>,
    run: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> Button {
    Button::new(SharedString::from(format!("{}-{}", id.0, id.1)))
        .ghost()
        .compact()
        .label(label.to_string())
        .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
}

impl SettingsView {
    fn navigation(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut nav = v_flex()
            .id("settings-navigation")
            .role(gpui::Role::Navigation)
            .aria_label("Settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .gap_0p5();
        for page in self.pages() {
            if matches!(page, Page::Account | Page::Server) {
                nav = nav.child(
                    div()
                        .px_2p5()
                        .pt_2()
                        .when(page == Page::Server, |el| el.mt_2())
                        .pb_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(if page == Page::Account {
                            "Personal"
                        } else {
                            "Server"
                        }),
                );
            }
            let selected = self.page == page;
            nav = nav.child(
                Button::new(SharedString::from(format!("page-{}", page.label())))
                    .ghost()
                    .h(px(35.))
                    .debug_selector(move || format!("page-{}", page.label()))
                    .accessibility_label(page.label())
                    .toggled(selected)
                    .when(selected, |b| b.bg(theme.accent))
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2p5()
                            .child(
                                div()
                                    .text_color(if selected {
                                        theme.primary_hover
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(page.icon()),
                            )
                            .child(
                                div()
                                    .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD))
                                    .child(page.label()),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.open(page, window, cx))),
            );
        }
        nav
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let page = self.page;
        let compact = window.viewport_size().width < px(740.);
        let chat = self.chat.upgrade().unwrap();
        let chat = chat.read(cx);
        let in_voice = chat.voice.read(cx).channel_id.is_some();
        let header = || {
            h_flex()
                .h(px(48.))
                .flex_none()
                .border_b_1()
                .border_color(theme.border)
        };
        let sidebar = v_flex()
            .w(px(if compact && !in_voice { 188. } else { 240. }))
            .h_full()
            .flex_none()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(
                header().px_2().child(
                    Button::new("close-settings")
                        .debug_selector(|| "back-to-chat".into())
                        .ghost()
                        .icon(IconName::ArrowLeft)
                        .label("Back to chat")
                        .tooltip("Back to chat (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                ),
            )
            .child(self.navigation(cx))
            .child(chat.render_voice_panel(window, cx));
        let content = match page {
            Page::Account => self.render_account(window.viewport_size().width < px(990.), cx),
            Page::Voice => self.render_voice(cx),
            Page::Server => self.render_server(cx),
            Page::Channels => self.render_channels(cx),
            Page::Roles => self.render_roles(cx),
            Page::Invites => self.render_invites(cx),
            Page::Emoji => self.render_emoji(cx),
        };
        let main = v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                header()
                    .px_4()
                    .gap_2()
                    .text_sm()
                    .when(!compact, |el| {
                        el.px_6()
                            .text_color(theme.muted_foreground)
                            .child("Settings")
                            .child(IconName::ChevronRight)
                    })
                    .child(
                        div()
                            .text_color(theme.foreground)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(page.label()),
                    ),
            )
            .child(
                div()
                    .id(page.label())
                    .role(gpui::Role::Group)
                    .aria_label(page.label())
                    .flex_1()
                    .overflow_y_scroll()
                    .p_6()
                    .when(compact, |el| el.p_4())
                    .child(
                        div()
                            .max_w(px(match page {
                                Page::Account => 800.,
                                Page::Channels | Page::Roles | Page::Invites | Page::Emoji => 900.,
                                _ => 600.,
                            }))
                            .child(content),
                    ),
            );
        h_flex()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Settings")
            .capture_action(
                cx.listener(|this, _: &gpui_component::input::Escape, window, cx| {
                    this.close(window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(sidebar)
            .child(main)
    }
}
