//! Settings and the owner's administration, shown in place of the channel:
//! the account (profile, presence, password, 2FA), voice and video devices
//! with global voice keys, server settings,
//! channels and categories with private channels and
//! overrides, roles, and invites. Each page shows only to members holding its
//! permission. Moderation lives on member profiles in `chat.rs`.

use std::{collections::HashMap, sync::Arc};

mod admin;
mod appearance;
pub(crate) mod avatar;
pub(crate) mod controls;
mod delay;
mod overrides;
mod storage;
pub(crate) use delay::ReleaseDelay;
use overrides::OverrideRequest;

use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    kbd::Kbd,
    notification::Notification,
    scroll::Scrollbar,
    v_flex,
};
use gpui_kit_assets::IconName;
use ripcord_client::{
    Client, State,
    protocol::{
        ChannelKind, ChannelOverride, Empty, FileRef, Invite, OWNER_ROLE_ID, Permission,
        PresenceStatus, TempFile,
        methods::{
            CategoryIdParams, ChangePassword, ChangePasswordParams, ChannelIdParams,
            ChannelOverrideSubject, CreateCategory, CreateCategoryParams, CreateChannel,
            CreateChannelParams, CreateEmoji, CreateEmojiParams, CreateInvite, CreateInviteParams,
            CreateRole, DeleteCategory, DeleteChannel, DeleteChannelOverride, DeleteEmoji,
            DeleteInvite, DeleteRole, EmojiIdParams, GetChannelOverrides, InviteIdParams,
            ListInvites, PasswordAndCodeParams, PasswordParams, RenameEmoji, RenameEmojiParams,
            ReorderCategories, ReorderCategoriesParams, ReorderChannels, ReorderChannelsParams,
            RoleIdParams, SetAvatar, SetBanner, SetChannelOverride, SetChannelOverrideParams,
            SetDefaultRole, SetImageParams, SetServerLogo, SetStatus, SetStatusParams,
            SignOutEverywhere, TotpConfirm, TotpConfirmParams, TotpDisable,
            TotpRegenerateRecoveryCodes, TotpSetup, TotpSetupOutput, UpdateCategory,
            UpdateCategoryParams, UpdateChannel, UpdateChannelParams, UpdateProfile,
            UpdateProfileParams, UpdateRole, UpdateRoleParams, UpdateServerSettings,
            UpdateServerSettingsParams,
        },
    },
};

use crate::{
    chat::{
        ChatView, Panel, call, call_renewing, local_date, profile_card, profile_cover, upload_file,
    },
    media::{audio, capture, ptt},
    net,
    theme::{HoverButton, Role as Type, TypeStyle as _, palette, radius, resolve, size, space, ui},
    voice::{Prefs, Voice},
    widgets::{self, field, labelled_input, segment, segment_group},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Account,
    Appearance,
    Voice,
    Server,
    Access,
    Invites,
    Channels,
    Roles,
    Emoji,
    Storage,
    #[cfg(debug_assertions)]
    Library,
}

impl Page {
    fn label(self) -> &'static str {
        match self {
            Page::Account => "My account",
            Page::Appearance => "Appearance",
            Page::Voice => "Voice & video",
            Page::Server => "Overview",
            Page::Access => "Access",
            Page::Storage => "Storage",
            Page::Channels => "Channels",
            Page::Roles => "Roles",
            Page::Invites => "Invites",
            Page::Emoji => "Emoji",
            #[cfg(debug_assertions)]
            Page::Library => "Component library",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Page::Account => IconName::UserRound,
            Page::Appearance => IconName::Monitor,
            Page::Voice => IconName::Mic,
            Page::Server => IconName::Server,
            Page::Access => IconName::Lock,
            Page::Storage => IconName::HardDrive,
            Page::Channels => IconName::Hash,
            Page::Roles => IconName::Shield,
            Page::Invites => IconName::Link2,
            Page::Emoji => IconName::FaceSlightlySmiling,
            #[cfg(debug_assertions)]
            Page::Library => IconName::AppWindow,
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
    /// The name for a new category or channel, or a category rename.
    pub new_name: Entity<InputState>,
    pub channel_name: Entity<InputState>,
    pub channel_topic: Entity<InputState>,
    pub role_name: Entity<InputState>,
    pub role_color: Entity<InputState>,
    pub invite_uses: Entity<InputState>,
    /// The name for a new custom emoji.
    pub emoji_name: Entity<InputState>,
    /// The new name for the emoji being renamed in its row.
    pub emoji_rename: Entity<InputState>,
    pub push_release_delay: Entity<InputState>,
}

impl Inputs {
    fn focused_draft_bounds(
        &self,
        window: &Window,
        cx: &gpui::App,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        if self.bio.focus_handle(cx).is_focused(window) {
            return Some(self.bio.read(cx).input_bounds());
        }
        [&self.name, &self.banner, &self.push_release_delay]
            .into_iter()
            .find(|input| input.focus_handle(cx).is_focused(window))
            .map(|input| input.read(cx).input_bounds())
    }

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

struct Enrolment {
    setup: TotpSetupOutput,
    qr: Option<Arc<gpui::RenderImage>>,
}

fn copy_credential(text: &str, success: &'static str, window: &mut Window, cx: &mut gpui::App) {
    // GPUI doesn't report failed writes, including a busy Windows clipboard.
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    let notice = if cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .as_deref()
        == Some(text)
    {
        Notification::success(success)
    } else {
        Notification::warning("Could not verify the copy. Check what you paste or try again.")
    };
    window.push_notification(notice, cx);
}

pub struct SettingsView {
    #[cfg(debug_assertions)]
    library: Option<Entity<crate::library::Library>>,
    client: Arc<Client>,
    /// The server's HTTP origin, for uploads and image URLs.
    origin: String,
    state: Arc<State>,
    chat: WeakEntity<ChatView>,
    /// Whether Access shows the field for a new server password.
    password_form: bool,
    password_request: Option<gpui::Task<()>>,
    focus: gpui::FocusHandle,
    editing_banner: bool,
    adding_emoji: bool,
    emoji_request: Option<gpui::Task<()>>,
    cancel_emoji_upload: Option<tokio::sync::oneshot::Sender<()>>,
    adding_invite: bool,
    /// The emoji whose row shows the rename field.
    pub renaming_emoji: Option<i64>,
    pub page: Page,
    page_changed: Option<std::time::Instant>,
    navigation_scroll: gpui::ScrollHandle,
    appearance: Option<appearance::Preview>,
    storage: storage::Storage,
    pub inputs: Inputs,
    /// `Me::totp_enabled` holds until the next `ready`, so enrolment here
    /// tracks its own result.
    totp_enabled: bool,
    totp_setup: Option<Enrolment>,
    /// Codes from a confirmed enrolment or a regeneration, shown in their
    /// own step until the user says they saved them.
    recovery_codes: Vec<String>,
    /// Whether My account shows Security rather than Profile.
    account_security: bool,
    /// The open security form, `"password"` or `"two-factor"`.
    security_form: Option<&'static str>,
    pub channel: Option<i64>,
    override_view: overrides::OverrideView,
    overrides: Vec<ChannelOverride>,
    override_request: Option<gpui::Task<()>>,
    override_error: Option<String>,
    /// Whether the open channel's editor shows Access rather than details.
    channel_access: bool,
    channel_drafts: HashMap<i64, (String, String)>,
    channel_scroll: gpui::ScrollHandle,
    role_scroll: gpui::ScrollHandle,
    reveal_editor: bool,
    created: Option<(Page, i64)>,
    pub role: Option<i64>,
    role_permissions: Vec<Permission>,
    role_drafts: HashMap<i64, UpdateRoleParams>,
    permission_groups: [bool; 4],
    pub invites: Vec<Invite>,
    /// The invite whose code was copied last, which shows Copied.
    copied_invite: Option<i64>,
    /// Input and output device names and cameras, listed when the voice page
    /// opens.
    pub devices: Option<(Vec<String>, Vec<String>, Vec<capture::Camera>)>,
    // Talk, mute. Both changes are saved together so they can swap keys.
    voice_keys: Option<[Option<String>; 2]>,
    delay: Entity<ReleaseDelay>,
    recording: Option<(usize, gpui::Subscription)>,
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

fn value(input: &Entity<InputState>, cx: &gpui::App) -> String {
    input.read(cx).value().trim().to_string()
}

fn invite_limit(uses: &str) -> Option<i64> {
    if uses.is_empty() {
        Some(1)
    } else {
        uses.parse().ok().filter(|n| (0..=100).contains(n))
    }
}

fn heading(text: impl Into<SharedString>) -> impl IntoElement {
    div().type_role(Type::Title).child(text.into())
}

fn page_description(detail: &'static str, cx: &gpui::App) -> gpui::Div {
    div()
        .flex_1()
        .min_w(ui(168.))
        .type_role(Type::Caption)
        .text_color(palette(cx).secondary)
        .child(detail)
}

fn section_break(cx: &gpui::App) -> gpui::Div {
    div().my(ui(20.)).h(px(1.)).flex_none().bg(palette(cx).rule)
}

fn section_title(title: &'static str, detail: &'static str, cx: &gpui::App) -> gpui::Div {
    v_flex()
        .gap(space::XS)
        .mb(space::MD)
        .text_color(palette(cx).heading)
        .child(heading(title))
        .child(
            div()
                .type_role(Type::Caption)
                .text_color(palette(cx).secondary)
                .child(detail),
        )
}

fn setting_row(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    cx: &gpui::App,
) -> gpui::Div {
    let colors = palette(cx);
    let detail = detail.into();
    h_flex().min_h(ui(44.)).flex_wrap().gap(space::MD).child(
        v_flex()
            .flex_1()
            .min_w(ui(125.))
            .gap(ui(2.))
            .text_color(colors.heading)
            .child(div().type_role(Type::Label).child(title.into()))
            .when(!detail.is_empty(), |el| {
                el.child(
                    div()
                        .type_role(Type::Caption)
                        .text_color(colors.secondary)
                        .child(detail),
                )
            }),
    )
}

pub(crate) fn wide_row(
    label: &'static str,
    detail: &'static str,
    control: impl IntoElement,
    stacked: bool,
    cx: &gpui::App,
) -> gpui::Div {
    setting_row(label, detail, cx)
        .when(stacked, |row| {
            row.flex_col()
                .flex_nowrap()
                .items_stretch()
                .gap(space::XS)
                .py(ui(6.))
        })
        .child(
            div()
                .when(!stacked, |el| el.w(gpui::relative(0.55)).max_w(ui(352.)))
                .child(control),
        )
}

fn inline_field(label: &'static str, input: &Entity<InputState>) -> impl IntoElement {
    div().flex_auto().min_w_0().child(field(label, input))
}

fn list_metadata(cx: &gpui::App) -> gpui::Div {
    h_flex()
        .flex_wrap()
        .gap_x(space::MD)
        .type_role(Type::Caption)
        .text_color(palette(cx).secondary)
}

pub(crate) fn status_control<T: 'static>(
    status: Option<PresenceStatus>,
    change: fn(&mut T, PresenceStatus, &mut Window, &mut Context<T>),
    cx: &Context<T>,
) -> impl IntoElement {
    let option = |id, label, value| {
        segment(id, label, status == Some(value), cx)
            .on_click(cx.listener(move |this, _, window, cx| change(this, value, window, cx)))
    };
    segment_group("status", "Status", cx)
        .child(option("status-online", "Online", PresenceStatus::Online))
        .child(option("status-away", "Away", PresenceStatus::Away))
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
            server_password: input("New server password", true, window, cx),
            new_name: input("Name", false, window, cx),
            channel_name: input("Channel name", false, window, cx),
            channel_topic: input("Topic", false, window, cx),
            role_name: input("Role name", false, window, cx),
            role_color: input("#99aab5", false, window, cx),
            invite_uses: input("1", false, window, cx),
            emoji_name: input("party_parrot", false, window, cx),
            emoji_rename: input("Emoji name", false, window, cx),
            push_release_delay: input("20", false, window, cx),
        };
        inputs.reset_profile(&state, window, cx);
        inputs.reset_server(&state, window, cx);
        let delay = cx.new(|cx| ReleaseDelay::new(inputs.push_release_delay.clone(), window, cx));
        cx.observe(&delay, |_, _, cx| cx.notify()).detach();
        for input in [
            &inputs.name,
            &inputs.banner,
            &inputs.server_name,
            &inputs.server_password,
            &inputs.channel_name,
            &inputs.channel_topic,
            &inputs.role_name,
            &inputs.role_color,
            &inputs.new_name,
            &inputs.invite_uses,
            &inputs.emoji_name,
            &inputs.emoji_rename,
            // These only feed the sidebar's unsaved-changes marks.
            &inputs.current_password,
            &inputs.new_password,
            &inputs.totp_password,
            &inputs.totp_code,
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
        let focus = controls::page_focus(window, cx);
        cx.on_blur(&focus, window, |this, _, cx| this.stop_recording(cx))
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.stop_recording(cx);
            }
        })
        .detach();
        cx.on_release(|this, cx| {
            this.clear_totp_setup(cx);
            if this.recording.is_some()
                && let Some(voice) = this.voice(cx)
            {
                voice.update(cx, |v, cx| v.set_recording_key(false, cx));
            }
        })
        .detach();
        Self {
            #[cfg(debug_assertions)]
            library: None,
            focus,
            editing_banner: false,
            renaming_emoji: None,
            adding_emoji: false,
            emoji_request: None,
            cancel_emoji_upload: None,
            adding_invite: false,
            totp_enabled: state.me.totp_enabled,
            client,
            origin,
            state,
            chat,
            password_form: false,
            password_request: None,
            page: Page::Account,
            page_changed: None,
            navigation_scroll: gpui::ScrollHandle::new(),
            appearance: None,
            storage: storage::Storage::default(),
            inputs,
            totp_setup: None,
            recovery_codes: Vec::new(),
            account_security: false,
            security_form: None,
            channel: None,
            override_view: Default::default(),
            overrides: Vec::new(),
            override_request: None,
            override_error: None,
            channel_access: false,
            channel_drafts: HashMap::new(),
            channel_scroll: gpui::ScrollHandle::new(),
            role_scroll: gpui::ScrollHandle::new(),
            reveal_editor: false,
            created: None,
            role: None,
            role_permissions: Vec::new(),
            role_drafts: HashMap::new(),
            permission_groups: [false, true, false, false],
            invites: Vec::new(),
            copied_invite: None,
            devices: None,
            voice_keys: None,
            delay,
            recording: None,
        }
    }

    /// Follows the client's state and drops a selection that went away.
    pub fn refresh(&mut self, state: Arc<State>, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .channel
            .is_some_and(|id| !state.channels.contains_key(&id))
        {
            self.channel = None;
        }
        if self.role.is_some_and(|id| !state.roles.contains_key(&id)) {
            self.role = None;
        }
        if self
            .renaming_emoji
            .is_some_and(|id| !state.emojis.contains_key(&id))
        {
            self.renaming_emoji = None;
        }
        self.channel_drafts.retain(|id, (name, topic)| {
            state
                .channels
                .get(id)
                .is_some_and(|c| admin::channel_changed(c, name, topic))
        });
        self.role_drafts.retain(|id, draft| {
            state.roles.get(id).is_some_and(|r| {
                admin::role_changed(r, &draft.name, &draft.color, &draft.permissions)
            })
        });
        let had_overrides = self
            .state
            .has_permission(Permission::ManageChannelPermissions);
        self.state = state;
        if !self
            .state
            .has_permission(Permission::ManageChannelPermissions)
            || self.channel.is_none()
        {
            self.override_view = Default::default();
            self.overrides.clear();
            self.override_request = None;
            self.override_error = None;
        } else if !had_overrides {
            self.request_overrides(OverrideRequest::Load, window, cx);
        }
        let pages = self.pages();
        if !pages.contains(&Page::Emoji) || !self.state.has_permission(Permission::UploadFiles) {
            self.cancel_emoji_upload(window, cx);
        }
        if !pages.contains(&Page::Storage) {
            self.storage = storage::Storage::default();
        }
        if !pages.contains(&self.page) {
            self.page = Page::Account;
        }
        self.open_created(window, cx);
        cx.notify();
    }

    // The create reply and the list update can arrive in either order.
    fn open_created(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.created {
            Some((page, _)) if page != self.page => (),
            Some((Page::Channels, id)) if self.state.channels.contains_key(&id) => {
                self.toggle_channel(id, window, cx);
            }
            Some((Page::Roles, id)) if self.state.roles.contains_key(&id) => {
                self.toggle_role(id, window, cx);
            }
            _ => return,
        }
        self.created = None;
    }

    /// The pages the caller may open.
    pub fn pages(&self) -> Vec<Page> {
        let s = &self.state;
        let mut pages = vec![Page::Account, Page::Appearance, Page::Voice, Page::Server];
        if s.has_permission(Permission::ManageSettings) {
            pages.push(Page::Access);
        }
        if s.has_permission(Permission::ManageInvites) {
            pages.push(Page::Invites);
        }
        if s.has_permission(Permission::ManageChannels)
            || s.has_permission(Permission::ManageCategories)
            || s.has_permission(Permission::ManageChannelPermissions)
        {
            pages.push(Page::Channels);
        }
        if s.has_permission(Permission::ManageRoles) {
            pages.push(Page::Roles);
        }
        if s.has_permission(Permission::ManageEmojis) {
            pages.push(Page::Emoji);
        }
        if s.has_permission(Permission::ManageStorage)
            || s.has_permission(Permission::ManageSettings)
        {
            pages.push(Page::Storage);
        }
        #[cfg(debug_assertions)]
        pages.push(Page::Library);
        pages
    }

    pub fn open(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pages().contains(&page) {
            return;
        }
        self.stop_recording(cx);
        self.focus.focus(window, cx);
        if self.page != page {
            if self.page == Page::Voice
                && let Some(voice) = self.voice(cx)
            {
                voice.update(cx, |v, cx| v.set_mic_test(false, cx));
            }
            #[cfg(debug_assertions)]
            {
                self.library = (page == Page::Library).then(|| {
                    let library = cx.new(|cx| crate::library::Library::new(window, cx));
                    cx.observe(&library, |_, _, cx| cx.notify()).detach();
                    library
                });
            }
            self.page_changed = Some(cx.background_executor().now());
        }
        self.page = page;
        if page == Page::Storage && !self.has_draft(page, cx) {
            self.request_storage(None, window, cx);
        }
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
            if self.voice_keys.is_none() {
                self.reset_voice_keys(window, cx);
            } else {
                self.delay.update(cx, ReleaseDelay::clear_error);
            }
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(voice) = self.voice(cx) else {
            return;
        };
        voice.update(cx, |voice, cx| {
            let mut prefs = voice.prefs.clone();
            change(&mut prefs);
            voice.set_prefs(prefs, cx)
        });
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            if let Some(voice) = self.voice(cx) {
                voice.update(cx, |v, cx| v.set_recording_key(false, cx));
            }
            cx.notify();
        }
    }

    fn record_key(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(voice) = self.voice(cx) else { return };
        voice.update(cx, |v, cx| v.set_recording_key(true, cx));
        self.focus.focus(window, cx);
        let focus = self.focus.clone();
        let settings = cx.weak_entity();
        // Intercept before normal actions (including Escape and app shortcuts).
        let subscription = cx.intercept_keystrokes(move |event, window, cx| {
            if !focus.is_focused(window) {
                return;
            }
            cx.stop_propagation();
            let _ = settings.update(cx, |this, cx| {
                match event.keystroke.key.as_str() {
                    "shift" | "alt" | "control" | "platform" | "function" => return,
                    "escape" => (),
                    _ => {
                        let Some(key) = ptt::record(&event.keystroke) else {
                            return window.push_notification(
                                Notification::error("Unsupported shortcut. Try another key."),
                                cx,
                            );
                        };
                        if let Some(keys) = &mut this.voice_keys {
                            keys[index] = Some(key);
                        }
                    }
                }
                this.stop_recording(cx);
            });
        });
        self.recording = Some((index, subscription));
        cx.notify();
    }

    fn shortcut_error(&self) -> Option<String> {
        let [talk, mute] = self.voice_keys.as_ref()?;
        let mut first = None;
        for (label, key) in [("Push to talk", talk), ("Push to mute", mute)] {
            let Some(key) = key else { continue };
            match ptt::Keybind::parse(key) {
                Ok(bind) if Some(bind) == first => {
                    return Some("Choose different keys for push to talk and push to mute.".into());
                }
                Ok(bind) => first = Some(bind),
                Err(error) => return Some(format!("{label}: {error}")),
            }
        }
        None
    }

    fn save_voice_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_recording(cx);
        let Some([talk, mute]) = self.voice_keys.clone() else {
            return;
        };
        let Some(delay) = self.delay.update(cx, |delay, cx| delay.accept(window, cx)) else {
            return;
        };
        self.set_voice_prefs(
            |p| {
                p.push_to_talk = talk;
                p.push_to_mute = mute;
                p.push_release_delay_ms = delay;
            },
            window,
            cx,
        );
    }

    fn reset_voice_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_recording(cx);
        let Some(voice) = self.voice(cx) else { return };
        let prefs = voice.read(cx).prefs.clone();
        self.voice_keys = Some([prefs.push_to_talk, prefs.push_to_mute]);
        self.delay.update(cx, |delay, cx| {
            delay.reset(prefs.push_release_delay_ms, window, cx)
        });
        cx.notify();
    }

    fn render_voice(&self, stacked: bool, cx: &Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let Some(voice) = self.voice(cx) else {
            return div().into_any_element();
        };
        let voice = voice.read(cx);
        let prefs = &voice.prefs;
        let Some((inputs, outputs, cameras)) = &self.devices else {
            return div()
                .text_color(colors.secondary)
                .child("Listing devices…")
                .into_any_element();
        };
        let names = |list: &Vec<String>| list.iter().map(|n| (n.clone(), n.clone())).collect();
        let devices = v_flex()
            .child(device_menu(
                "voice-input",
                "Microphone",
                stacked,
                &prefs.input,
                names(inputs),
                cx,
                |p, v| p.input = v,
            ))
            .child(device_menu(
                "voice-output",
                "Speakers",
                stacked,
                &prefs.output,
                names(outputs),
                cx,
                |p, v| p.output = v,
            ))
            .child(wide_row(
                "Master output",
                "Adjusts voices, streams and sound effects immediately.",
                crate::mixer::Volume::master(&voice.output),
                stacked,
                cx,
            ));
        let testing = voice.testing_mic();
        let in_call = voice.channel_id.is_some();
        let detail = if in_call {
            "Leave the call to test your microphone."
        } else if voice.output.read(cx).master_muted() {
            "Turn up Master output to hear the test."
        } else if testing {
            "Playing locally. No audio is sent to the call."
        } else {
            "Listen locally before joining. Use headphones to avoid feedback."
        };
        let test = setting_row("Microphone test", detail, cx).child(
            widgets::button("test-mic")
                .debug_selector(|| "test-mic".into())
                .when(testing, |button| button.primary())
                .when(!testing, |button| button.outline())
                .label(if testing { "Stop test" } else { "Test mic" })
                .when(in_call, widgets::disable)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(voice) = this.voice(cx) {
                        voice.update(cx, |v, cx| v.set_mic_test(!testing, cx));
                    }
                })),
        );
        let toggle = |id: &'static str,
                      label: &'static str,
                      detail: &'static str,
                      checked,
                      disabled,
                      set: fn(&mut Prefs, bool)| {
            setting_row(label, detail, cx).child(
                div().debug_selector(move || id.into()).child(
                    widgets::switch(id)
                        .checked(checked)
                        .when(disabled, widgets::disable)
                        .accessibility_label(label)
                        .on_change(cx.listener(move |this, checked: &bool, window, cx| {
                            this.set_voice_prefs(|p| set(p, *checked), window, cx)
                        })),
                ),
            )
        };
        let processing = prefs.processing;
        let page = v_flex()
            .child(section_title(
                "Devices",
                "Changes apply immediately, even during a call.",
                cx,
            ))
            .child(devices)
            .child(test.mt(space::SM))
            .when(capture::SUPPORTED, |row| {
                row.child(device_menu(
                    "voice-camera",
                    "Camera",
                    stacked,
                    &prefs.camera,
                    cameras
                        .iter()
                        .map(|c| (c.id.clone(), c.name.clone()))
                        .collect(),
                    cx,
                    |p, v| p.camera = v,
                ))
                .child(toggle(
                    "mirror-camera-preview",
                    "Mirror camera preview",
                    "Flip your view horizontally. Others still see the original picture.",
                    prefs.mirror_camera_preview,
                    false,
                    |p, on| p.mirror_camera_preview = on,
                ))
            })
            .child(section_break(cx))
            .child(div().mb(space::SM).child(heading("Microphone processing")))
            .child(toggle(
                "echo-cancellation",
                "Echo cancellation",
                "Keep speaker audio out of your microphone.",
                processing.echo_cancellation,
                false,
                |p, on| p.processing.echo_cancellation = on,
            ))
            .child(toggle(
                "noise-suppression",
                "Noise suppression",
                "Reduce background noise.",
                processing.noise_suppression,
                false,
                |p, on| p.processing.noise_suppression = on,
            ))
            .child(toggle(
                "advanced-noise-suppression",
                "Advanced noise suppression",
                if processing.noise_suppression {
                    "Uses more CPU and adds a short delay."
                } else {
                    "Turn on noise suppression to use this."
                },
                processing.noise_suppression && prefs.advanced_noise_suppression,
                !processing.noise_suppression,
                |p, on| p.advanced_noise_suppression = on,
            ))
            .child(toggle(
                "automatic-gain-control",
                "Automatic gain control",
                "Keep your voice at a consistent volume.",
                processing.automatic_gain_control,
                false,
                |p, on| p.processing.automatic_gain_control = on,
            ));
        if !ptt::SUPPORTED {
            return page.into_any_element();
        }
        let detail = if self.recording.is_some() {
            "Press a key combination, or Esc to cancel recording."
        } else {
            "Changes apply when you save. Hold a shortcut in any app. Mute wins if you hold both."
        };
        let mut shortcuts = v_flex().child(section_title("Global shortcuts", detail, cx));
        for (index, label, record, clear) in [
            (0, "Push to talk", "record-talk", "clear-talk"),
            (1, "Push to mute", "record-mute", "clear-mute"),
        ] {
            let active = self.recording.as_ref().is_some_and(|(i, _)| *i == index);
            let chord = self
                .voice_keys
                .as_ref()
                .and_then(|keys| keys[index].as_deref());
            let text = match (active, chord) {
                (true, _) => "Press keys…".to_owned(),
                (_, Some(chord)) => chord
                    .split('+')
                    .map(ptt::label)
                    .collect::<Vec<_>>()
                    .join(" + "),
                _ => "Set shortcut".to_owned(),
            };
            let control = h_flex()
                .min_w(ui(200.))
                .max_w_full()
                .min_h(size::CHANNEL_ROW)
                .rounded(radius::CONTROL)
                .border_1()
                .bg(colors.raised)
                .border_color(if active { colors.accent } else { colors.rule })
                .child(
                    widgets::button(record)
                        .ghost()
                        .min_h(ui(30.))
                        .px(space::SM)
                        .flex_auto()
                        .min_w_0()
                        .accessibility_label(format!("{label}: {text}"))
                        .tooltip(text.clone())
                        .child(if let Some(chord) = chord.filter(|_| !active) {
                            h_flex().w_full().overflow_hidden().gap(ui(2.)).children(
                                chord.split('+').map(|part| {
                                    let key = match part {
                                        "Control" => "Ctrl",
                                        _ => ptt::label(part),
                                    };
                                    Kbd::label(key.to_owned())
                                        .outline()
                                        .type_role(Type::Caption)
                                        .text_color(colors.body)
                                        .bg(colors.control_highlight)
                                }),
                            )
                        } else {
                            div()
                                .w_full()
                                .type_role(Type::Caption)
                                .text_color(colors.accent)
                                .child(text)
                        })
                        .debug_selector(move || record.into())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.record_key(index, window, cx)
                        })),
                )
                .when(chord.is_some() && !active, |el| {
                    el.child(
                        widgets::icon_button(
                            clear,
                            gpui_component::IconName::Close,
                            format!("Clear {label}"),
                        )
                        .text_color(colors.secondary)
                        .tooltip("Clear shortcut")
                        .debug_selector(move || clear.into())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stop_recording(cx);
                            if let Some(keys) = &mut this.voice_keys {
                                keys[index] = None;
                            }
                            cx.notify();
                        })),
                    )
                });
            shortcuts = shortcuts.child(setting_row(label, "", cx).child(control));
        }
        let error = self.shortcut_error();
        let delay = wide_row(
            "Release delay",
            if processing.noise_suppression && prefs.advanced_noise_suppression {
                "Extends the hold after you let go to avoid clipping speech."
            } else {
                "How long the shortcut stays active after you let go."
            },
            self.delay.clone(),
            stacked,
            cx,
        )
        .when(!stacked, |row| row.items_start())
        .mt(space::SM);
        page.child(section_break(cx))
            .child(shortcuts)
            .when_some(error.as_ref(), |el, error| {
                el.child(
                    div()
                        .type_role(Type::Caption)
                        .text_color(colors.danger)
                        .child(error.clone()),
                )
            })
            .child(delay)
            .into_any_element()
    }

    fn shortcut_actions(&self, cx: &Context<Self>) -> gpui::Div {
        controls::save_bar(
            widgets::button("cancel-voice-keys")
                .label("Cancel")
                .debug_selector(|| "cancel-voice-keys".into())
                .on_click(cx.listener(|this, _, window, cx| this.reset_voice_keys(window, cx))),
            widgets::button("save-voice-keys")
                .label("Save shortcuts")
                .when(self.shortcut_error().is_some(), widgets::disable)
                .debug_selector(|| "save-voice-keys".into())
                .on_click(cx.listener(|this, _, window, cx| this.save_voice_keys(window, cx))),
            cx,
        )
    }

    fn has_draft(&self, page: Page, cx: &gpui::App) -> bool {
        let inputs = &self.inputs;
        match page {
            Page::Account => {
                self.profile_dirty(&self.profile_changes(cx))
                    || self.totp_setup.is_some()
                    || !self.recovery_codes.is_empty()
                    || [
                        &inputs.current_password,
                        &inputs.new_password,
                        &inputs.totp_password,
                        &inputs.totp_code,
                    ]
                    .iter()
                    .any(|i| !i.read(cx).value().is_empty())
            }
            Page::Appearance => self.appearance.is_some(),
            Page::Voice => self.voice_keys.as_ref().is_some_and(|[talk, mute]| {
                self.voice(cx).is_some_and(|voice| {
                    let prefs = &voice.read(cx).prefs;
                    *talk != prefs.push_to_talk
                        || *mute != prefs.push_to_mute
                        || value(&inputs.push_release_delay, cx)
                            != prefs.push_release_delay_ms.to_string()
                })
            }),
            Page::Server => {
                self.state.has_permission(Permission::ManageSettings) && self.server_dirty(cx)
            }
            Page::Access => {
                self.password_request.is_none()
                    && !inputs.server_password.read(cx).value().is_empty()
            }
            Page::Storage => self.storage.dirty(cx),
            Page::Channels => {
                self.override_view.dirty()
                    || !self.channel_drafts.is_empty()
                    || self
                        .channel
                        .and_then(|id| self.state.channels.get(&id))
                        .is_some_and(|c| self.channel_dirty(c, cx))
            }
            Page::Roles => {
                !self.role_drafts.is_empty()
                    || self
                        .role
                        .and_then(|id| self.state.roles.get(&id))
                        .is_some_and(|r| self.role_dirty(r, cx))
            }
            Page::Invites => !value(&inputs.invite_uses, cx).is_empty(),
            #[cfg(debug_assertions)]
            Page::Library => false,
            Page::Emoji => {
                !value(&inputs.emoji_name, cx).is_empty()
                    || self
                        .renaming_emoji
                        .and_then(|id| self.state.emojis.get(&id))
                        .is_some_and(|e| value(&inputs.emoji_rename, cx) != e.name)
            }
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.chat.clone();
        self.confirm_close("chat", window, cx, move |window, cx| {
            chat.update(cx, |chat, cx| chat.close_settings(window, cx))
                .ok();
        });
    }

    pub(crate) fn confirm_close(
        &mut self,
        destination: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        leave: impl Fn(&mut Window, &mut gpui::App) + Clone + 'static,
    ) {
        let pending = if self.saving_override() {
            Some("Wait for the permission change to finish.")
        } else if self.cancel_emoji_upload.is_some() {
            Some("Wait for the upload or cancel it in Emoji.")
        } else if self.emoji_request.is_some() {
            Some("Wait for the emoji to finish saving.")
        } else {
            self.password_request
                .is_some()
                .then_some("Wait for the server password change to finish.")
        };
        if let Some(message) = pending {
            window.push_notification(Notification::info(message), cx);
            return;
        }
        self.stop_recording(cx);
        let pages: Vec<_> = self
            .pages()
            .into_iter()
            .filter(|page| self.has_draft(*page, cx))
            .collect();
        let drafts: Vec<_> = pages.iter().map(|page| page.label()).collect();
        // Offer a way to the first edited page the user isn't already on.
        let review = pages.into_iter().find(|page| *page != self.page);
        let view = cx.entity().downgrade();
        let pages = match drafts.as_slice() {
            [] => return leave(window, cx),
            [page] => page.to_string(),
            [first @ .., last] => format!("{} and {last}", first.join(", ")),
        };
        let message = format!(
            "Returning to {destination} discards only unsaved edits in {pages}. Changes already applied stay in effect."
        );
        crate::app::confirm(
            window,
            cx,
            "discard-changes",
            "Discard changes",
            "Keep editing",
            move |dialog, _| {
                let view = view.clone();
                dialog
                    .title("Discard unsaved changes?")
                    .description(message.clone())
                    .when_some(review, |dialog, page| {
                        dialog.child(
                            widgets::button("review-draft")
                                .key_context("ConfirmBody")
                                .outline()
                                .w_full()
                                .icon(page.icon())
                                .label(format!("Review {}", page.label()))
                                .debug_selector(|| "review-draft".into())
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    view.update(cx, |this, cx| this.open(page, window, cx)).ok();
                                }),
                        )
                    })
            },
            leave,
        );
    }

    fn pick_image(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, std::path::PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| then(this, path, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    pub fn pick_and_upload(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, TempFile, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.pick_image(window, cx, |this, path, window, cx| {
            let client = this.client.clone();
            let upload = net::spawn(cx, async move { upload_file(&client, path).await });
            cx.spawn_in(window, async move |this, cx| {
                let result = upload.await;
                this.update_in(cx, |this, window, cx| match result {
                    Ok(file) => then(this, file, window, cx),
                    Err(message) => window.push_notification(Notification::error(message), cx),
                })
                .ok();
            })
            .detach();
        });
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

    fn profile_dirty(&self, changes: &UpdateProfileParams) -> bool {
        self.state.my_member().is_some_and(|m| {
            changes.name.as_deref() != Some(m.name.as_str())
                || changes.bio.as_deref().unwrap_or_default()
                    != m.bio.as_deref().unwrap_or_default()
                || changes.banner_color != m.banner_color
        })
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

    fn confirm_sign_out_everywhere(&self, window: &mut Window, cx: &mut Context<Self>) {
        admin::confirm(
            &cx.weak_entity(),
            "Sign out everywhere?".into(),
            "This ends your calls and signs you out of this server on every device, including this one. Your account and messages stay here.",
            "Sign out everywhere",
            window,
            cx,
            |this, window, cx| {
                // The terminal close clears this device, just like a remote reset.
                call::<SignOutEverywhere, _>(&this.client, Empty {}, window, cx, |_, _, _, _| {});
            },
        );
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
            this.security_form = None;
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

    fn clear_totp_setup(&mut self, cx: &mut gpui::App) {
        if let Some(image) = self.totp_setup.take().and_then(|s| s.qr) {
            cx.drop_image(image, None);
        }
    }

    /// Opens a security form, or closes it. Either way the security fields
    /// start empty and an unconfirmed 2FA setup is dropped.
    fn toggle_security_form(
        &mut self,
        form: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inputs = &self.inputs;
        for input in [
            &inputs.current_password,
            &inputs.new_password,
            &inputs.totp_password,
            &inputs.totp_code,
        ] {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.clear_totp_setup(cx);
        self.security_form = (self.security_form != Some(form)).then_some(form);
        self.focus.focus(window, cx);
        cx.notify();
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
                // The URI contains a credential. Render once, outside the shared image cache.
                let qr = setup
                    .uri
                    .starts_with("otpauth://totp/")
                    .then(|| qrcode::QrCode::new(setup.uri.as_bytes()).ok())
                    .flatten()
                    .map(|code| {
                        let pixels = code
                            .render::<image::Rgba<u8>>()
                            .min_dimensions(600, 600)
                            .build();
                        Arc::new(gpui::RenderImage::new([image::Frame::new(pixels)]))
                    });
                this.clear_totp_setup(cx);
                this.totp_setup = Some(Enrolment { setup, qr });
                this.clear_totp_inputs(window, cx);
                cx.notify();
            },
        );
    }

    pub fn totp_enabled(&self) -> bool {
        self.totp_enabled
    }

    pub fn confirm_totp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Enrolment { setup, .. }) = &self.totp_setup else {
            return;
        };
        let params = TotpConfirmParams {
            setup_token: setup.setup_token.clone(),
            code: value(&self.inputs.totp_code, cx),
        };
        // The codes belong to this setup, even if the form closes meanwhile.
        let codes = setup.recovery_codes.clone();
        call_renewing::<TotpConfirm, _>(&self.client, params, window, cx, |this, window, cx| {
            this.totp_enabled = true;
            this.clear_totp_setup(cx);
            this.recovery_codes = codes;
            this.security_form = None;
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
            this.security_form = None;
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
                this.security_form = None;
                this.clear_totp_inputs(window, cx);
                cx.notify();
            },
        );
    }

    fn download_codes(&self, window: &mut Window, cx: &mut Context<Self>) {
        let path = cx.prompt_for_new_path(
            &std::env::home_dir().unwrap_or_default(),
            Some("ripcord-recovery-codes.txt"),
        );
        let codes = self.recovery_codes.join("\n");
        let executor = cx.background_executor().clone();
        window
            .spawn(cx, async move |cx| {
                let saved = match path.await {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(path))) => executor
                        .spawn(async move {
                            use std::io::Write as _;
                            // Publish only a complete file, private to its owner on Unix.
                            let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
                            file.write_all(codes.as_bytes())?;
                            file.persist(path)?;
                            std::io::Result::Ok(())
                        })
                        .await
                        .is_ok(),
                    _ => false,
                };
                let _ = cx.update(|window, cx| {
                    let notice = if saved {
                        Notification::success("Recovery codes saved")
                    } else {
                        Notification::error("Could not save recovery codes. Try another location.")
                    };
                    window.push_notification(notice, cx);
                });
            })
            .detach();
    }

    // Server.

    fn server_dirty(&self, cx: &gpui::App) -> bool {
        let server = &self.state.server;
        value(&self.inputs.server_name, cx) != server.name
            || self.inputs.server_description.read(cx).value().trim()
                != server.description.as_deref().unwrap_or_default()
    }

    fn save_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            ..Default::default()
        };
        call::<UpdateServerSettings, _>(&self.client, params, window, cx, |_, _, window, cx| {
            window.push_notification(Notification::success("Server details saved"), cx)
        });
    }

    /// Sets the shared server password, or removes it when `password` is
    /// empty.
    fn set_server_password(
        &mut self,
        password: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.password_request.is_some() {
            return;
        }
        self.focus.focus(window, cx);
        let removed = password.is_empty();
        let params = UpdateServerSettingsParams {
            password: Some(password),
            ..Default::default()
        };
        let client = self.client.clone();
        let response = net::spawn(cx, async move {
            client.request::<UpdateServerSettings>(params).await
        });
        self.password_request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = response.await;
            this.update_in(cx, |this, window, cx| {
                this.password_request = None;
                let notice = match result {
                    Ok(_) => {
                        this.password_form = false;
                        this.inputs
                            .server_password
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        Notification::success(if removed {
                            "Server password removed"
                        } else {
                            "Server password set"
                        })
                    }
                    Err(error) => Notification::error(crate::connect::describe(&error)),
                };
                window.push_notification(notice, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn confirm_remove_server_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        admin::confirm(
            &cx.weak_entity(),
            "Remove the server password?".into(),
            "Members will no longer need the shared password to register or sign in.",
            "Remove",
            window,
            cx,
            |this, w, cx| this.set_server_password(String::new(), w, cx),
        );
    }

    fn set_registration(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let params = UpdateServerSettingsParams {
            allow_new_users: Some(open),
            ..Default::default()
        };
        call::<UpdateServerSettings, _>(
            &self.client,
            params,
            window,
            cx,
            move |_, _, window, cx| {
                let message = if open {
                    "Registration opened"
                } else {
                    "New members now need an invite"
                };
                window.push_notification(Notification::success(message), cx)
            },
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
                this.created = Some((Page::Channels, channel.id));
                this.open_created(window, cx);
            },
        );
    }

    pub fn edit_channel(&mut self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.state.channels.get(&channel_id) else {
            return;
        };
        let (name, topic) = self.channel_drafts.remove(&channel_id).unwrap_or_else(|| {
            (
                channel.name.clone(),
                channel.topic.clone().unwrap_or_default(),
            )
        });
        self.inputs
            .channel_name
            .update(cx, |i, cx| i.set_value(name, window, cx));
        self.inputs
            .channel_topic
            .update(cx, |i, cx| i.set_value(topic, window, cx));
        self.channel = Some(channel_id);
        self.channel_access = false;
        self.override_view = Default::default();
        self.overrides.clear();
        self.request_overrides(OverrideRequest::Load, window, cx);
        cx.notify();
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

    // Roles.

    pub fn edit_role(&mut self, role_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(role) = self.state.roles.get(&role_id) else {
            return;
        };
        let (name, color, permissions) = match self.role_drafts.remove(&role_id) {
            Some(draft) => (draft.name, draft.color, draft.permissions),
            None => (
                role.name.clone(),
                role.color.clone(),
                role.permissions.clone(),
            ),
        };
        self.role_permissions = permissions;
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
            |this, role, window, cx| {
                this.created = Some((Page::Roles, role.id));
                this.open_created(window, cx);
            },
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
        let params = self.role_changes(role_id, cx);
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

    fn cancel_emoji_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cancel) = self.cancel_emoji_upload.take() {
            // Stop both the network transfer and its GPUI continuation. A file
            // that finished just before Cancel must not start CreateEmoji.
            let _ = cancel.send(());
            self.emoji_request = None;
            window.push_notification(Notification::info("Emoji upload cancelled."), cx);
            cx.notify();
        }
    }

    fn create_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = value(&self.inputs.emoji_name, cx);
        if name.is_empty() {
            window.push_notification(Notification::error("Name the emoji first"), cx);
            return;
        }
        self.pick_image(window, cx, move |this, path, window, cx| {
            if !this.adding_emoji
                || this.emoji_request.is_some()
                || !this.state.has_permission(Permission::ManageEmojis)
                || !this.state.has_permission(Permission::UploadFiles)
                || value(&this.inputs.emoji_name, cx) != name
            {
                return;
            }
            this.focus.focus(window, cx);
            let client = this.client.clone();
            let (cancel, cancelled) = tokio::sync::oneshot::channel();
            this.cancel_emoji_upload = Some(cancel);
            let upload = net::spawn(cx, async move {
                tokio::select! {
                    _ = cancelled => None,
                    result = upload_file(&client, path) => Some(result),
                }
            });
            this.emoji_request = Some(cx.spawn_in(window, async move |this, cx| {
                let Some(uploaded) = upload.await else { return };
                let result = match uploaded {
                    Ok(file) => {
                        // Once sent, the server may commit the change even if we stop waiting.
                        let Ok(create) = this.update(cx, |this, cx| {
                            this.cancel_emoji_upload = None;
                            cx.notify();
                            let client = this.client.clone();
                            let params = CreateEmojiParams {
                                file_id: file.id,
                                name,
                            };
                            net::spawn(cx, async move {
                                tokio::time::timeout(
                                    std::time::Duration::from_secs(30),
                                    client.request::<CreateEmoji>(params),
                                )
                                .await
                                .map_err(
                                    |_| "Saving timed out. Check the emoji list before retrying.",
                                )?
                                .map_err(|error| crate::connect::describe(&error))
                            })
                        }) else {
                            return;
                        };
                        create.await
                    }
                    Err(message) => Err(message),
                };
                this.update_in(cx, |this, window, cx| {
                    this.cancel_emoji_upload = None;
                    this.emoji_request = None;
                    match result {
                        Ok(_) => {
                            this.adding_emoji = false;
                            this.inputs
                                .emoji_name
                                .update(cx, |i, cx| i.set_value("", window, cx));
                        }
                        Err(message) => window.push_notification(Notification::error(message), cx),
                    }
                    cx.notify();
                })
                .ok();
            }));
            cx.notify();
        });
    }

    /// Opens the rename field in `emoji_id`'s row, filled with its name.
    pub fn start_rename_emoji(
        &mut self,
        emoji_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(emoji) = self.state.emojis.get(&emoji_id) else {
            return;
        };
        let input = self.inputs.emoji_rename.clone();
        input.update(cx, |i, cx| {
            i.set_value(emoji.name.clone(), window, cx);
            i.focus(window, cx);
        });
        self.renaming_emoji = Some(emoji_id);
        cx.notify();
    }

    pub fn rename_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(emoji_id) = self.renaming_emoji else {
            return;
        };
        let name = value(&self.inputs.emoji_rename, cx);
        if name.is_empty() {
            window.push_notification(Notification::error("Type the new name first"), cx);
            return;
        }
        let params = RenameEmojiParams { emoji_id, name };
        call::<RenameEmoji, _>(
            &self.client,
            params,
            window,
            cx,
            move |this, emoji, window, cx| {
                if this.renaming_emoji == Some(emoji_id) {
                    this.renaming_emoji = None;
                }
                window.push_notification(
                    Notification::success(format!("Renamed :{}:", emoji.name)),
                    cx,
                );
                cx.notify();
            },
        );
    }

    fn confirm_delete_emoji(&self, emoji_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(emoji) = self.state.emojis.get(&emoji_id) else {
            return;
        };
        let title = format!("Delete :{}:?", emoji.name);
        admin::confirm(
            &cx.weak_entity(),
            title,
            "This can’t be undone.",
            "Delete",
            window,
            cx,
            move |this, w, cx| this.delete_emoji(emoji_id, w, cx),
        );
    }

    fn delete_emoji(&mut self, emoji_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = EmojiIdParams { emoji_id };
        call::<DeleteEmoji, _>(&self.client, params, window, cx, |_, _, window, cx| {
            window.push_notification(Notification::success("Emoji deleted"), cx)
        });
    }

    // Invites.

    pub fn create_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let uses = value(&self.inputs.invite_uses, cx);
        let Some(max_uses) = invite_limit(&uses) else {
            return;
        };
        let params = CreateInviteParams {
            max_uses: Some(max_uses),
            ..Default::default()
        };
        call::<CreateInvite, _>(
            &self.client,
            params,
            window,
            cx,
            move |this, invite, window, cx| {
                if value(&this.inputs.invite_uses, cx) == uses {
                    this.adding_invite = false;
                    this.inputs
                        .invite_uses
                        .update(cx, |i, cx| i.set_value("", window, cx));
                }
                cx.write_to_clipboard(ClipboardItem::new_string(invite.code.clone()));
                window.push_notification(Notification::success("Invite created and copied"), cx);
                this.copied_invite = Some(invite.id);
                this.invites.push(invite);
                cx.notify();
            },
        );
    }

    fn copy_invite(&mut self, invite_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(invite) = self.invites.iter().find(|i| i.id == invite_id) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(invite.code.clone()));
        window.push_notification(Notification::success("Invite code copied"), cx);
        self.copied_invite = Some(invite_id);
        cx.notify();
    }

    fn confirm_revoke_invite(&self, invite_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(invite) = self.invites.iter().find(|i| i.id == invite_id) else {
            return;
        };
        let title = format!("Revoke {}?", invite.code);
        admin::confirm(
            &cx.weak_entity(),
            title,
            "People can no longer use this code to join.",
            "Revoke",
            window,
            cx,
            move |this, w, cx| this.delete_invite(invite_id, w, cx),
        );
    }

    fn delete_invite(&mut self, invite_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = InviteIdParams { invite_id };
        call::<DeleteInvite, _>(
            &self.client,
            params,
            window,
            cx,
            move |this, _, window, cx| {
                this.invites.retain(|i| i.id != invite_id);
                window.push_notification(Notification::success("Invite revoked"), cx);
                cx.notify();
            },
        );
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
    fn profile_actions(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        let changes = self.profile_changes(cx);
        if self.account_security || !self.recovery_codes.is_empty() || !self.profile_dirty(&changes)
        {
            return None;
        }
        Some(controls::save_bar(
            widgets::button("cancel-profile")
                .label("Cancel")
                .debug_selector(|| "cancel-profile".into())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.inputs.reset_profile(&this.state, window, cx);
                    this.editing_banner = false;
                    cx.notify();
                })),
            widgets::button("save-profile")
                .label("Save profile")
                .when(
                    self.invalid_colour(&changes) || changes.name.is_none(),
                    widgets::disable,
                )
                .on_click(cx.listener(|this, _, window, cx| this.save_profile(window, cx))),
            cx,
        ))
    }

    fn invalid_colour(&self, changes: &UpdateProfileParams) -> bool {
        // An omitted colour keeps the saved colour on the server.
        match changes.banner_color.as_deref() {
            Some(value) => crate::parse_color(value).is_none(),
            None => self
                .state
                .my_member()
                .is_some_and(|m| m.banner_color.is_some()),
        }
    }

    fn render_account(&self, stacked: bool, cx: &Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let me = self.state.my_member();
        let status = me.map(|m| m.status);
        let totp = if self.totp_enabled {
            v_flex()
                .gap(space::SM)
                .child(field("Password", &self.inputs.totp_password))
                .child(field("Authenticator code", &self.inputs.totp_code))
                .child(
                    h_flex()
                        .justify_end()
                        .flex_wrap()
                        .gap(space::SM)
                        .child(
                            widgets::button("regenerate-codes")
                                .outline()
                                .label("New recovery codes")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.regenerate_codes(window, cx)
                                })),
                        )
                        .child(
                            widgets::button("disable-totp")
                                .danger()
                                .label("Turn off 2FA")
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.disable_totp(window, cx)
                                    }),
                                ),
                        ),
                )
        } else if let Some(Enrolment { setup, qr }) = &self.totp_setup {
            v_flex()
                .gap(space::MD)
                .child(
                    h_flex()
                        .gap(space::LG)
                        .when(stacked, |row| row.flex_col().items_start())
                        .when_some(qr.clone(), |row, image| {
                            row.child(
                                img(image)
                                    .size(ui(192.))
                                    .flex_none()
                                    .debug_selector(|| "totp-qr".into())
                                    .aria_label("Scan with your authenticator app"),
                            )
                        })
                        .child(
                            v_flex()
                                .min_w_0()
                                .gap(space::SM)
                                .when(!stacked, |col| col.flex_1())
                                .child(heading(if qr.is_some() {
                                    "Scan with your authenticator app"
                                } else {
                                    "Add this key to your authenticator app"
                                }))
                                .child(
                                    div()
                                        .type_role(Type::Label)
                                        .text_color(colors.secondary)
                                        .child(if qr.is_some() {
                                            "Can’t scan? Enter this setup key instead."
                                        } else {
                                            "The QR code is unavailable. Use manual setup instead."
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .id("totp-secret")
                                        .aria_label("Authenticator secret")
                                        .flex_wrap()
                                        .gap_x(space::SM)
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .children(setup.secret.as_bytes().chunks(4).map(|group| {
                                            div().child(String::from_utf8_lossy(group).into_owned())
                                        })),
                                )
                                .child(
                                    widgets::button("copy-totp-key")
                                        .outline()
                                        .self_start()
                                        .icon(IconName::Copy)
                                        .label("Copy key")
                                        .debug_selector(|| "copy-totp-key".into())
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(enrolment) = &this.totp_setup {
                                                copy_credential(
                                                    &enrolment.setup.secret,
                                                    "Setup key copied",
                                                    window,
                                                    cx,
                                                );
                                            }
                                        })),
                                ),
                        ),
                )
                .child(field("Authenticator code", &self.inputs.totp_code))
                .child(
                    widgets::button("confirm-totp")
                        .self_end()
                        .primary()
                        .label("Turn on 2FA")
                        .on_click(cx.listener(|this, _, window, cx| this.confirm_totp(window, cx))),
                )
        } else {
            v_flex()
                .gap(space::SM)
                .child(field("Password", &self.inputs.totp_password))
                .child(
                    widgets::button("start-totp")
                        .self_end()
                        .outline()
                        .label("Set up two-factor sign-in")
                        .on_click(cx.listener(|this, _, window, cx| this.start_totp(window, cx))),
                )
        };
        let changes = self.profile_changes(cx);
        let colour = changes.banner_color.as_deref().and_then(crate::parse_color);
        let invalid_colour = self.invalid_colour(&changes);
        let editor = v_flex()
            .min_w_0()
            .gap(space::MD)
            .when(!stacked, |el| el.flex_1().gap(space::LG))
            .when(self.editing_banner, |el| {
                let has_banner = me.is_some_and(|m| m.banner.is_some());
                el.child(
                    v_flex()
                        .gap(space::SM)
                        .child(self.banner_actions(has_banner, cx))
                        .child(
                            div()
                                .type_role(Type::Caption)
                                .text_color(colors.secondary)
                                .child("Image uploads and removals apply immediately."),
                        ),
                )
            })
            .when(self.editing_banner || invalid_colour, |el| {
                el.child(widgets::colour_field(
                    "Banner colour",
                    &self.inputs.banner,
                    colour,
                    invalid_colour,
                    cx,
                ))
            })
            .child(field("Display name", &self.inputs.name))
            .child(labelled_input(
                "About me",
                Textarea::new(&self.inputs.bio).aria_label("About me"),
            ))
            .child(
                setting_row("Status", "Updates immediately.", cx)
                    .mt(space::XS)
                    .pt(ui(20.))
                    .border_t_1()
                    .border_color(colors.rule)
                    .child(status_control(status, Self::set_status, cx)),
            );
        let preview = me.map(|member| {
            let mut preview = member.clone();
            if let Some(name) = changes.name {
                preview.name = name;
            }
            preview.bio = changes.bio;
            preview.banner_color = changes.banner_color.or(preview.banner_color);
            let card = if stacked {
                profile_cover(&preview, &self.origin, cx)
                    .pb(space::SM)
                    .child(
                        div()
                            .absolute()
                            .left(ui(96.))
                            .right(space::MD)
                            .top(ui(94.))
                            .truncate()
                            .type_role(Type::Title)
                            .text_color(colors.heading)
                            .child(preview.name.clone()),
                    )
            } else {
                profile_card(&preview, &self.state, &self.origin, cx)
            };
            let edit = |id: &'static str| {
                widgets::button(id)
                    .debug_selector(move || id.into())
                    .block_mouse_except_scroll()
                    .absolute()
                    .small()
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .hover(colors.control_highlight)
                            .active(colors.selected),
                    )
                    .bg(colors.navigation)
            };
            let avatar_action = if member.avatar.is_some() {
                "Replace avatar"
            } else {
                "Upload avatar"
            };
            card.relative()
                .when(member.avatar.is_some(), |card| {
                    card.child(
                        div()
                            .id("edit-avatar")
                            .debug_selector(|| "edit-avatar".into())
                            .role(gpui::Role::Button)
                            .aria_label("Edit avatar")
                            .tab_index(0)
                            .absolute()
                            .left(space::LG)
                            .top(ui(54.))
                            .size(ui(66.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(colors.media_backdrop.opacity(0.55))
                            .text_color(colors.media_ink)
                            .opacity(0.)
                            .hover(|el| el.opacity(1.))
                            .focus_visible(|el| el.opacity(1.))
                            .child(IconName::Pencil)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_avatar(None, window, cx)
                            })),
                    )
                })
                .child(
                    edit("upload-avatar")
                        .size(ui(28.))
                        .rounded_full()
                        .left(ui(58.))
                        .top(ui(94.))
                        .icon(IconName::Camera)
                        .accessibility_label(avatar_action)
                        .tooltip(avatar_action)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.pick_image(window, cx, |this, path, window, cx| {
                                this.edit_avatar(Some(path), window, cx)
                            })
                        })),
                )
                .when(member.avatar.is_some(), |card| {
                    card.child(
                        edit("remove-avatar")
                            .size(ui(28.))
                            .rounded_full()
                            .left(space::MD)
                            .top(ui(94.))
                            .icon(IconName::Trash)
                            .accessibility_label("Remove avatar")
                            .tooltip("Remove avatar")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_remove_avatar(window, cx)
                            })),
                    )
                })
                .child(
                    edit("banner")
                        .top_2p5()
                        .right_2p5()
                        .icon(IconName::Image)
                        .label("Banner")
                        .toggled(self.editing_banner)
                        .when(self.editing_banner, |b| b.text_color(colors.accent))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.focus.focus(window, cx);
                            this.editing_banner = !this.editing_banner;
                            cx.notify();
                        })),
                )
        });
        if !self.recovery_codes.is_empty() {
            return v_flex()
                .gap(space::LG)
                .child(
                    h_flex()
                        .gap(space::SM)
                        .text_color(colors.accent)
                        .child(IconName::Shield)
                        .child(heading("Save your recovery codes")),
                )
                .child(div().type_role(Type::Label).child(
                    "Each code signs you in once if you lose your authenticator. You won’t see these again. Keep the plain text file or copied codes somewhere private.",
                ))
                .child(
                    h_flex()
                        .id("recovery-codes")
                        .debug_selector(|| "recovery-codes".into())
                        .aria_label("Recovery codes")
                        .flex_wrap()
                        .gap_x(space::XL)
                        .gap_y(space::SM)
                        .p(space::LG)
                        .rounded(radius::PANEL)
                        .bg(colors.raised)
                        .font_family(cx.theme().mono_font_family.clone())
                        .children(
                            self.recovery_codes
                                .iter()
                                .map(|code| div().w(ui(150.)).child(code.clone())),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(space::SM)
                        .child(
                            widgets::button("copy-codes")
                                .outline()
                                .icon(IconName::Copy)
                                .label("Copy all")
                                .debug_selector(|| "copy-codes".into())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    copy_credential(
                                        &this.recovery_codes.join("\n"),
                                        "Recovery codes copied",
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            widgets::button("download-codes")
                                .outline()
                                .icon(IconName::Download)
                                .label("Download .txt")
                                .debug_selector(|| "download-codes".into())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.download_codes(window, cx)
                                })),
                        ),
                )
                .child(
                    widgets::button("codes-saved")
                        .self_end()
                        .primary()
                        .label("I've saved my codes")
                        .debug_selector(|| "codes-saved".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.recovery_codes.clear();
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        let tab = |id: &'static str, label: &'static str, security: bool| {
            segment(id, label, self.account_security == security, cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.account_security = security;
                    cx.notify();
                },
            ))
        };
        let tabs = segment_group("account-view", "Account view", cx)
            .self_start()
            .child(tab("account-profile", "Profile", false))
            .child(tab("account-security", "Security", true));
        if !self.account_security {
            return v_flex()
                .gap(space::LG)
                .child(
                    h_flex()
                        .flex_wrap()
                        .justify_between()
                        .gap(space::SM)
                        .child(tabs)
                        .child(
                            widgets::button("sign-out")
                                .outline()
                                .label("Sign out")
                                .tooltip("Sign out on this device")
                                .debug_selector(|| "sign-out".into())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.chat.update(cx, |chat, cx| chat.sign_out(cx)).ok();
                                })),
                        ),
                )
                .child(if stacked {
                    v_flex().gap(space::MD).children(preview).child(editor)
                } else {
                    h_flex()
                        .items_start()
                        .gap(space::XL)
                        .child(editor)
                        .children(preview)
                })
                .into_any_element();
        }
        let row = |title: &'static str, detail: String, action: Button| {
            setting_row(title, detail, cx).child(action)
        };
        let toggle = |form: &'static str, closed: &'static str| {
            let id = format!("toggle-{form}");
            widgets::button(SharedString::from(id.clone()))
                .outline()
                .label(if self.security_form == Some(form) {
                    "Close"
                } else {
                    closed
                })
                .debug_selector(move || id)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_security_form(form, window, cx)
                }))
        };
        let form = |content: gpui::Div| {
            content
                .p(space::LG)
                .mt(space::MD)
                .rounded(radius::PANEL)
                .bg(colors.raised)
        };
        let password = v_flex()
            .gap(space::MD)
            .child(
                h_flex()
                    .when(stacked, |row| row.flex_col().items_stretch())
                    .gap(space::MD)
                    .child(inline_field(
                        "Current password",
                        &self.inputs.current_password,
                    ))
                    .child(inline_field(
                        "New password (8–128 characters)",
                        &self.inputs.new_password,
                    )),
            )
            .child(
                widgets::button("change-password")
                    .self_end()
                    .primary()
                    .label("Change password")
                    .on_click(cx.listener(|this, _, window, cx| this.change_password(window, cx))),
            );
        v_flex()
            .child(tabs)
            .child(
                v_flex()
                    .mt(space::LG)
                    .gap(space::XS)
                    .child(heading("Server"))
                    .child(
                        div()
                            .id("connected-server")
                            .role(gpui::Role::Label)
                            .aria_label(self.origin.clone())
                            .type_role(Type::Caption)
                            .text_color(colors.secondary)
                            .child(self.origin.clone()),
                    )
                    .child(crate::connect::trust_notice(cx)),
            )
            .children(crate::chat::reset_notices(&self.state.me.reset_notices, cx))
            .child(section_break(cx))
            .child(
                v_flex()
                    .gap(space::MD)
                    .child(heading("Sign-in"))
                    .child(row(
                        "Password",
                        "Changing your password ends calls and signs out other devices.".into(),
                        toggle("password", "Change"),
                    ))
                    .when(self.security_form == Some("password"), |el| {
                        el.child(form(password))
                    })
                    .child(row(
                        "Two-factor sign-in",
                        if self.totp_enabled {
                            "On. Signing in also asks for a code from your authenticator app."
                        } else {
                            "Off. Use an authenticator app for extra protection."
                        }
                        .to_string(),
                        toggle(
                            "two-factor",
                            if self.totp_enabled {
                                "Manage"
                            } else {
                                "Set up"
                            },
                        ),
                    ))
                    .when(self.security_form == Some("two-factor"), |el| {
                        el.child(form(totp))
                    }),
            )
            .child(section_break(cx))
            .child(
                v_flex()
                    .gap(space::MD)
                    .child(heading("Sessions"))
                    .child(row(
                        "All devices",
                        "Lost a device? End all sessions on this server.".into(),
                        widgets::button("sign-out-everywhere")
                            .outline()
                            .text_color(colors.danger)
                            .label("Sign out everywhere")
                            .debug_selector(|| "sign-out-everywhere".into())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_sign_out_everywhere(window, cx)
                            })),
                    )),
            )
            .into_any_element()
    }

    fn join_rules(&self, cx: &Context<Self>) -> gpui::Div {
        let server = &self.state.server;
        let (title, detail) = match (server.allow_new_users, server.has_password) {
            (false, false) => ("Invite only", "New members need an invite code."),
            (false, true) => (
                "Invite only",
                "New members need both an invite code and the server password.",
            ),
            (true, false) => (
                "Open registration",
                "Anyone with the server address can create an account.",
            ),
            (true, true) => (
                "Open registration",
                "Anyone with the server address and server password can join without an invite.",
            ),
        };
        h_flex()
            .gap(space::MD)
            .flex_wrap()
            .child(
                div()
                    .text_color(palette(cx).secondary)
                    .child(if server.allow_new_users {
                        IconName::Users
                    } else {
                        IconName::Lock
                    }),
            )
            .child(setting_row(title, detail, cx).flex_1().min_w(ui(160.)))
            .when(
                self.page != Page::Access && self.state.has_permission(Permission::ManageSettings),
                |el| {
                    el.child(
                        widgets::button("manage-access")
                            .ghost()
                            .label("Manage access")
                            .text_color(palette(cx).secondary)
                            .debug_selector(|| "manage-access".into())
                            .on_click(cx.listener(|this, _, w, cx| this.open(Page::Access, w, cx))),
                    )
                },
            )
            .when(
                self.page != Page::Invites && self.state.has_permission(Permission::ManageInvites),
                |el| {
                    el.child(
                        widgets::button("open-invites")
                            .primary()
                            .icon(IconName::Link2)
                            .label("Invites")
                            .debug_selector(|| "open-invites".into())
                            .on_click(
                                cx.listener(|this, _, w, cx| this.open(Page::Invites, w, cx)),
                            ),
                    )
                },
            )
    }

    fn server_logo(&self, side: f32, cx: &gpui::App) -> gpui::AnyElement {
        let colors = palette(cx);
        let server = &self.state.server;
        match &server.logo {
            Some(file) => img(self.file_url(file))
                .size(ui(side))
                .rounded(radius::PANEL)
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size(ui(side))
                .rounded(radius::PANEL)
                .bg(colors.selected)
                .flex()
                .items_center()
                .justify_center()
                .type_role(Type::Heading)
                .text_color(colors.accent)
                .child(
                    server
                        .name
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                )
                .into_any_element(),
        }
    }

    fn server_errors(&self, cx: &gpui::App) -> (bool, bool) {
        (
            !(2..=24).contains(&value(&self.inputs.server_name, cx).chars().count()),
            self.inputs
                .server_description
                .read(cx)
                .value()
                .trim()
                .chars()
                .count()
                > 128,
        )
    }

    fn server_actions(&self, cx: &Context<Self>) -> gpui::Div {
        let (bad_name, long_description) = self.server_errors(cx);
        controls::save_bar(
            widgets::button("cancel-server")
                .label("Cancel")
                .debug_selector(|| "cancel-server".into())
                .on_click(
                    cx.listener(|this, _, w, cx| this.inputs.reset_server(&this.state, w, cx)),
                ),
            widgets::button("save-server")
                .label("Save details")
                .debug_selector(|| "save-server".into())
                .when(bad_name || long_description, widgets::disable)
                .on_click(cx.listener(|this, _, w, cx| this.save_server(w, cx))),
            cx,
        )
    }

    fn render_server(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let can_manage = self.state.has_permission(Permission::ManageSettings);
        let can_upload = self.state.has_permission(Permission::UploadFiles);
        let server = &self.state.server;
        let members = self.state.members.values().filter(|m| !m.banned);
        let count = members.clone().count();
        let online = members
            .filter(|m| !matches!(m.status, PresenceStatus::Offline | PresenceStatus::Unknown))
            .count();
        let identity = v_flex()
            .child(
                img(crate::chat::DUSK.clone())
                    .w_full()
                    .h(ui(140.))
                    .flex_none()
                    .rounded(radius::PANEL)
                    .object_fit(gpui::ObjectFit::Cover),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(space::MD)
                    .pt(space::MD)
                    .child(
                        div()
                            .flex_none()
                            .ml(space::LG)
                            .mt(ui(-38.))
                            .rounded(radius::PANEL)
                            .bg(colors.chat)
                            .p(space::XS)
                            .child(self.server_logo(74., cx)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(ui(140.))
                            .child(
                                div()
                                    .truncate()
                                    .type_role(Type::Heading)
                                    .text_color(colors.heading)
                                    .child(server.name.clone()),
                            )
                            .child(
                                div()
                                    .type_role(Type::Caption)
                                    .text_color(colors.secondary)
                                    .child(format!(
                                        "{count} member{} · {online} online · v{}",
                                        if count == 1 { "" } else { "s" },
                                        server.version
                                    )),
                            ),
                    )
                    .when(can_manage && can_upload, |el| {
                        el.child(
                            widgets::button("upload-logo")
                                .outline()
                                .icon(IconName::Image)
                                .tooltip("Logo changes apply immediately")
                                .label(if server.logo.is_some() {
                                    "Change logo"
                                } else {
                                    "Upload logo"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.upload_image::<SetServerLogo>(window, cx)
                                })),
                        )
                    })
                    .when(can_manage && server.logo.is_some(), |el| {
                        el.child(
                            widgets::button("remove-logo")
                                .ghost()
                                .small()
                                .text_color(colors.danger)
                                .label("Remove")
                                .accessibility_label("Remove logo")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    admin::confirm(
                                        &cx.weak_entity(),
                                        format!("Remove the logo for {}?", this.state.server.name),
                                        "The server initial will replace it immediately.",
                                        "Remove",
                                        window,
                                        cx,
                                        |this, w, cx| this.set_image::<SetServerLogo>(None, w, cx),
                                    )
                                })),
                        )
                    }),
            )
            .when_some(
                server
                    .description
                    .clone()
                    .filter(|d| !can_manage && !d.is_empty()),
                |el, d| el.child(div().mt(space::MD).type_role(Type::Label).child(d)),
            )
            .child(section_break(cx))
            .child(self.join_rules(cx));
        if !can_manage {
            return identity.into_any_element();
        }

        let details = {
            let (bad_name, long_description) = self.server_errors(cx);
            v_flex()
                .gap(space::MD)
                .child(heading("Server details"))
                .child(field("Server name", &self.inputs.server_name))
                .when(bad_name, |el| {
                    el.child(admin::validation_hint(
                        "Use 2 to 24 characters for the server name.",
                        cx,
                    ))
                })
                .child(labelled_input(
                    "Description",
                    Textarea::new(&self.inputs.server_description).aria_label("Description"),
                ))
                .when(long_description, |el| {
                    el.child(admin::validation_hint(
                        "Use up to 128 characters for the description.",
                        cx,
                    ))
                })
        };
        v_flex()
            .child(identity)
            .child(section_break(cx))
            .child(details)
            .into_any_element()
    }

    fn render_access(&self, stacked: bool, cx: &Context<Self>) -> gpui::AnyElement {
        let server = &self.state.server;
        let colors = palette(cx);
        let has_password = server.has_password;
        let pending = self.password_request.is_some();
        let password_actions = h_flex()
            .gap(space::SM)
            .flex_wrap()
            .child(
                widgets::button("change-server-password")
                    .outline()
                    .when(pending, widgets::disable)
                    .debug_selector(|| "change-server-password".into())
                    .label(match (self.password_form, has_password) {
                        (true, _) => "Cancel",
                        (false, true) => "Change password",
                        (false, false) => "Set password",
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.password_form = !this.password_form;
                        this.inputs
                            .server_password
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        if this.password_form {
                            this.inputs
                                .server_password
                                .update(cx, |i, cx| i.focus(window, cx));
                        }
                        cx.notify();
                    })),
            )
            .when(has_password && !self.password_form, |el| {
                el.child(
                    widgets::button("remove-server-password")
                        .ghost()
                        .small()
                        .when(pending, widgets::disable)
                        .label(if pending { "Removing…" } else { "Remove" })
                        .text_color(colors.danger)
                        .accessibility_label("Remove server password")
                        .debug_selector(|| "remove-server-password".into())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_remove_server_password(window, cx)
                        })),
                )
            });
        let password_row = v_flex().gap(space::MD)
        .child(h_flex().justify_between().child(heading("Server password"))
            .child(div().rounded(radius::SM).bg(colors.hover).px(space::SM).py(space::XS).type_role(Type::Caption).child(if has_password {"On"} else {"Off"})))
        .child(div().type_role(Type::Caption).text_color(colors.secondary)
            .child("A shared password for registration and every sign-in, including existing members. It’s separate from account passwords and invite codes."))
        .child(password_actions);
        let new_password = self.inputs.server_password.read(cx).value().to_string();
        let too_long = new_password.chars().count() > 32;
        let password_form = self.password_form.then(|| {
            h_flex()
                .when(stacked, |row| row.flex_col().items_stretch())
                .gap(space::SM)
                .p(space::LG)
                .bg(colors.raised)
                .rounded(radius::PANEL)
                .child(
                    div()
                        .when(!stacked, |el| el.flex_1())
                        .min_w_0()
                        .child(
                            Input::new(&self.inputs.server_password)
                                .disabled(pending)
                                .aria_label("New server password"),
                        )
                        .when(too_long, |el| {
                            el.child(admin::validation_hint("Use up to 32 characters.", cx))
                        }),
                )
                .child(
                    widgets::button("set-server-password")
                        .primary()
                        .label(if pending {
                            "Setting…"
                        } else {
                            "Set password"
                        })
                        .debug_selector(|| "set-server-password".into())
                        .when(
                            pending || new_password.is_empty() || too_long,
                            widgets::disable,
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_server_password(new_password.clone(), window, cx)
                        })),
                )
        });
        let open = server.allow_new_users;
        let policy = |id, icon, title, detail, allow| {
            controls::choice(id, Some(icon), title, detail, open == allow, cx).on_click(
                cx.listener(move |this, _, w, cx| {
                    if this.state.server.allow_new_users != allow {
                        this.set_registration(allow, w, cx);
                    }
                }),
            )
        };
        v_flex()
            .child(heading("Who can join"))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_stretch()
                    .gap(space::MD)
                    .mt(space::LG)
                    .child(policy(
                        "invite-only",
                        IconName::Link2,
                        "Invite only",
                        "New members need a valid invite code.",
                        false,
                    ))
                    .child(policy(
                        "allow-new-users",
                        IconName::Users,
                        "Open registration",
                        "New members can register without a code.",
                        true,
                    )),
            )
            .when(self.state.has_permission(Permission::ManageInvites), |el| {
                el.child(
                    setting_row("Invite codes", "Create, copy or revoke a code.", cx)
                        .mt(space::MD)
                        .child(
                            widgets::button("open-invites")
                                .ghost()
                                .label("Manage invites")
                                .debug_selector(|| "open-invites".into())
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.open(Page::Invites, w, cx)),
                                ),
                        ),
                )
            })
            .child(section_break(cx))
            .child(password_row)
            .children(password_form.map(|form| form.mt(space::MD)))
            .child(
                div()
                    .mt(space::SM)
                    .type_role(Type::Caption)
                    .text_color(colors.secondary)
                    .child("Setting or removing the password takes effect immediately."),
            )
            .into_any_element()
    }

    fn render_invites(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let now = jiff::Timestamp::now().as_millisecond();
        let uses = value(&self.inputs.invite_uses, cx);
        let invalid = invite_limit(&uses).is_none();
        let rows = self
            .invites
            .iter()
            .rev()
            .enumerate()
            .map(|(index, invite)| {
                let id = invite.id;
                let expiry = match invite.expires_at {
                    Some(at) if at <= now => "Expired".into(),
                    Some(at) => format!("Expires {}", local_date(at)),
                    None => "No expiry".into(),
                };
                let uses = match invite.max_uses {
                    Some(1) if invite.uses == 0 => "Single use".into(),
                    Some(1) => "Used".into(),
                    Some(max) if max > 0 => format!("{} of {max} uses", invite.uses),
                    _ => format!("Unlimited · {} used", invite.uses),
                };
                let creator = self.state.members.get(&invite.creator_id);
                let inactive = invite.expires_at.is_some_and(|at| at <= now)
                    || invite
                        .max_uses
                        .is_some_and(|max| max > 0 && invite.uses >= max);
                let copied = !inactive && self.copied_invite == Some(id);
                h_flex()
                    .id(("invite", id as u64))
                    .role(gpui::Role::ListItem)
                    .aria_label(SharedString::from(invite.code.clone()))
                    .flex_wrap()
                    .gap(space::MD)
                    .px(space::SM)
                    .py(space::LG)
                    .child(div().text_color(colors.secondary).child(IconName::Link2))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(ui(140.))
                            .gap(ui(2.))
                            .child(
                                div()
                                    .truncate()
                                    .type_role(Type::Navigation)
                                    .text_color(colors.heading)
                                    .child(invite.code.clone()),
                            )
                            .child(
                                list_metadata(cx)
                                    .child(div().child(uses))
                                    .child(div().whitespace_nowrap().child(expiry))
                                    .when_some(creator, |row, member| {
                                        row.child(
                                            div().truncate().child(format!("By {}", member.name)),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        widgets::button(("invite-copy", id as u64))
                            .outline()
                            .when(inactive, widgets::disable)
                            .small()
                            .min_w(ui(84.))
                            .when(copied, |button| button.text_color(colors.online))
                            .icon(if copied {
                                IconName::Check
                            } else {
                                IconName::Copy
                            })
                            .label(if copied { "Copied" } else { "Copy" })
                            .debug_selector(move || format!("invite-copy-{id}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.copy_invite(id, window, cx)
                            })),
                    )
                    .child(
                        widgets::button(("invite-revoke", id as u64))
                            .ghost()
                            .small()
                            .label("Revoke")
                            .text_color(colors.danger)
                            .debug_selector(move || format!("invite-revoke-{id}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.confirm_revoke_invite(id, window, cx)
                            })),
                    )
                    .map(|row| widgets::list_item(index, cx).child(row))
            });
        let empty = self.invites.is_empty().then(|| {
            v_flex()
                .items_center()
                .gap(space::XS)
                .py(space::XL)
                .text_color(colors.secondary)
                .child(IconName::Link2)
                .child(
                    div()
                        .mt(space::XS)
                        .text_color(colors.heading)
                        .type_role(Type::Title)
                        .child("No invite codes"),
                )
                .child(div().type_role(Type::Label).child(format!(
                    "Create a code to bring someone into {}.",
                    self.state.server.name
                )))
        });
        let form = controls::rail(cx)
            .child(
                div()
                    .type_role(Type::Caption)
                    .text_color(colors.secondary)
                    .child("Codes copy automatically. Leave uses blank for a single use."),
            )
            .child(labelled_input(
                "Maximum uses (0 for unlimited)",
                h_flex()
                    .gap(space::MD)
                    .flex_wrap()
                    .child(
                        div().w(ui(120.)).child(
                            Input::new(&self.inputs.invite_uses)
                                .aria_label("Maximum uses (0 for unlimited)"),
                        ),
                    )
                    .child(
                        widgets::button("create-invite")
                            .primary()
                            .label("Create and copy")
                            .when(invalid, widgets::disable)
                            .debug_selector(|| "create-invite".into())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.create_invite(window, cx)),
                            ),
                    ),
            ))
            .when(invalid, |el| {
                el.child(
                    admin::validation_hint("Enter a whole number from 0 to 100.", cx).mt(space::XS),
                )
            });
        v_flex()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(space::MD)
                    .mb(space::XL)
                    .child(page_description(
                        "Invite new members with a code that expires in 7 days.",
                        cx,
                    ))
                    .child(
                        widgets::button("new-invite")
                            .debug_selector(|| "new-invite".into())
                            .when(!self.adding_invite, |b| b.primary().icon(IconName::Plus))
                            .label(if self.adding_invite {
                                "Cancel"
                            } else {
                                "Create invite"
                            })
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.adding_invite = !this.adding_invite;
                                this.inputs.invite_uses.update(cx, |i, cx| {
                                    if this.adding_invite {
                                        i.focus(w, cx)
                                    } else {
                                        i.set_value("", w, cx)
                                    }
                                });
                                cx.notify();
                            })),
                    ),
            )
            .when(self.adding_invite, |el| el.child(form))
            .child(self.join_rules(cx).mb(space::XL))
            .child(heading(format!("Invite codes  {}", self.invites.len())))
            .child(
                v_flex()
                    .id("invite-list")
                    .role(gpui::Role::List)
                    .aria_label("Invites")
                    .mt(space::MD)
                    .children(rows)
                    .children(empty),
            )
            .into_any_element()
    }
}

impl SettingsView {
    fn confirm_remove_avatar(&self, window: &mut Window, cx: &mut Context<Self>) {
        admin::confirm(
            &cx.weak_entity(),
            "Remove your avatar?".into(),
            "Your initial will appear in its place.",
            "Remove avatar",
            window,
            cx,
            |this, window, cx| this.set_image::<SetAvatar>(None, window, cx),
        );
    }

    fn banner_actions(&self, has_banner: bool, cx: &Context<Self>) -> impl IntoElement {
        h_flex()
            .gap(space::XS)
            .flex_wrap()
            .child(
                widgets::button("upload-banner")
                    .outline()
                    .label(if has_banner {
                        "Replace banner"
                    } else {
                        "Upload banner"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.upload_image::<SetBanner>(window, cx)
                    })),
            )
            .when(has_banner, |el| {
                el.child(
                    widgets::button("remove-banner")
                        .ghost()
                        .text_color(palette(cx).danger)
                        .accessibility_label("Remove banner")
                        .label("Remove")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_image::<SetBanner>(None, window, cx)
                        })),
                )
            })
    }

    fn render_emoji(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let can_upload = self.state.has_permission(Permission::UploadFiles);
        let name_error = |name: &str, id: Option<i64>| {
            if !(2..=32).contains(&name.len())
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            {
                Some("Use 2 to 32 lowercase letters, digits or underscores.")
            } else if self
                .state
                .emojis
                .values()
                .any(|e| Some(e.id) != id && e.name == name)
            {
                Some("That emoji name is already in use.")
            } else {
                None
            }
        };
        let new_name = value(&self.inputs.emoji_name, cx);
        let error = name_error(&new_name, None);
        let mut emojis: Vec<_> = self.state.emojis.values().collect();
        emojis.sort_by(|a, b| a.name.cmp(&b.name));
        let empty = emojis.is_empty();
        let rows = emojis.into_iter().map(|emoji| {
            let id = emoji.id;
            let row = h_flex()
                .id(("emoji", id as u64))
                .role(gpui::Role::ListItem)
                .aria_label(SharedString::from(format!(":{}:", emoji.name)))
                .flex_wrap()
                .gap(space::SM)
                .py(space::SM)
                .border_1()
                .border_color(colors.rule)
                .rounded(radius::CONTROL);
            if self.renaming_emoji == Some(id) {
                let name = value(&self.inputs.emoji_rename, cx);
                let error = name_error(&name, Some(id));
                return row
                    .w_full()
                    .p(space::MD)
                    .border_color(colors.accent)
                    .child(img(self.file_url(&emoji.file)).size(ui(32.)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(ui(124.))
                            .child(Input::new(&self.inputs.emoji_rename).aria_label("Emoji name"))
                            .when_some(error, |el, message| {
                                el.child(admin::validation_hint(message, cx))
                            }),
                    )
                    .child(
                        widgets::button(("emoji-delete", id as u64))
                            .ghost()
                            .small()
                            .label("Delete")
                            .text_color(colors.danger)
                            .debug_selector(move || format!("emoji-delete-{id}"))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.confirm_delete_emoji(id, w, cx)
                            })),
                    )
                    .child(
                        h_flex()
                            .gap(space::SM)
                            .child(
                                widgets::button("emoji-rename-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .debug_selector(|| "emoji-rename-cancel".into())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.renaming_emoji = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                widgets::button("emoji-rename-save")
                                    .primary()
                                    .small()
                                    .label("Save name")
                                    .when(name == emoji.name || error.is_some(), widgets::disable)
                                    .debug_selector(|| "emoji-rename-save".into())
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.rename_emoji(w, cx)),
                                    ),
                            ),
                    );
            }
            let creator = self
                .state
                .members
                .get(&emoji.user_id)
                .map(|m| format!(" by {}", m.name))
                .unwrap_or_default();
            row.w(ui(112.)).p_0().child(
                widgets::button(("emoji-rename", id as u64))
                    .ghost()
                    .w_full()
                    .h(ui(106.))
                    .px(space::XS)
                    .accessibility_label(format!("Edit :{}:", emoji.name))
                    .tooltip(format!(
                        ":{}: · Added{creator} on {}",
                        emoji.name,
                        local_date(emoji.created_at)
                    ))
                    .child(
                        v_flex()
                            .w_full()
                            .items_center()
                            .gap(space::MD)
                            .child(
                                img(self.file_url(&emoji.file))
                                    .size(ui(34.))
                                    .object_fit(gpui::ObjectFit::Contain),
                            )
                            .child(
                                div()
                                    .max_w_full()
                                    .truncate()
                                    .type_role(Type::Caption)
                                    .text_color(colors.secondary)
                                    .child(format!(":{}:", emoji.name)),
                            ),
                    )
                    .when(self.renaming_emoji.is_some(), widgets::disable)
                    .debug_selector(move || format!("emoji-rename-{id}"))
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.start_rename_emoji(id, w, cx)),
                    ),
            )
        });
        let empty = empty.then(|| {
            v_flex()
                .w_full()
                .items_center()
                .gap(space::XS)
                .py(space::XL)
                .text_color(colors.secondary)
                .child(IconName::FaceSlightlySmiling)
                .child(
                    div()
                        .mt(space::XS)
                        .text_color(colors.heading)
                        .type_role(Type::Title)
                        .child("No custom emoji"),
                )
                .child(div().type_role(Type::Label).child(if can_upload {
                    "Uploaded emoji appear here for you to rename or delete."
                } else {
                    "Adding emoji requires permission to upload files."
                }))
        });
        let create = controls::rail(cx)
            .child(
                h_flex()
                    .gap(space::MD)
                    .flex_wrap()
                    .items_end()
                    .child(
                        div()
                            .flex_1()
                            .min_w(ui(160.))
                            .child(field("New emoji name", &self.inputs.emoji_name)),
                    )
                    .child(
                        widgets::button("create-emoji")
                            .debug_selector(|| "create-emoji".into())
                            .primary()
                            .label("Choose and upload")
                            .when(error.is_some(), widgets::disable)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.create_emoji(window, cx)),
                            ),
                    ),
            )
            .when_some(error, |el, message| {
                el.child(
                    admin::validation_hint(message, cx)
                        .mt(space::XS)
                        .when(new_name.is_empty(), |hint| {
                            hint.text_color(colors.secondary)
                        }),
                )
            })
            .child(
                widgets::button("cancel-emoji")
                    .ghost()
                    .self_start()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.adding_emoji = false;
                        this.inputs
                            .emoji_name
                            .update(cx, |i, cx| i.set_value("", w, cx));
                        cx.notify();
                    })),
            );
        v_flex()
            .when(can_upload && !self.adding_emoji, |el| {
                el.child(
                    widgets::button("new-emoji")
                        .debug_selector(|| "new-emoji".into())
                        .ghost()
                        .w_full()
                        .h(ui(112.))
                        .mb(space::XL)
                        .border_1()
                        .border_color(colors.control_border)
                        .bg(colors.accent.opacity(0.03))
                        .accessibility_label("Upload an emoji")
                        .child(
                            v_flex()
                                .items_center()
                                .text_color(colors.accent)
                                .gap(space::SM)
                                .child(IconName::Image)
                                .child("Upload an emoji")
                                .child(
                                    div()
                                        .type_role(Type::Caption)
                                        .text_color(colors.secondary)
                                        .child("Name it, then choose an image to upload."),
                                ),
                        )
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.adding_emoji = true;
                            this.inputs.emoji_name.update(cx, |i, cx| i.focus(w, cx));
                            cx.notify();
                        })),
                )
            })
            .when(can_upload && self.adding_emoji, |el| {
                if self.cancel_emoji_upload.is_some() {
                    el.child(
                        controls::rail(cx)
                            .child(format!("Uploading :{new_name}:…"))
                            .child(
                                widgets::button("cancel-emoji-upload")
                                    .debug_selector(|| "cancel-emoji-upload".into())
                                    .ghost()
                                    .self_start()
                                    .label("Cancel upload")
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.cancel_emoji_upload(w, cx)
                                    })),
                            ),
                    )
                } else if self.emoji_request.is_some() {
                    el.child(controls::rail(cx).child(format!("Saving :{new_name}:…")))
                } else {
                    el.child(create)
                }
            })
            .child(heading(format!(
                "Custom emoji  {}",
                self.state.emojis.len()
            )))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(ui(12.))
                    .id("emoji-list")
                    .role(gpui::Role::List)
                    .aria_label("Custom emoji")
                    .mt(space::LG)
                    .children(rows)
                    .children(empty),
            )
            .into_any_element()
    }
}

/// A labelled menu of devices, with the system default first.
fn device_menu(
    id: &'static str,
    label: &'static str,
    stacked: bool,
    current: &Option<String>,
    devices: Vec<(String, String)>,
    cx: &Context<SettingsView>,
    set: fn(&mut Prefs, Option<String>),
) -> impl IntoElement {
    let choices: Vec<(Option<String>, String)> =
        std::iter::once((None, "System default".to_string()))
            .chain(devices.into_iter().map(|(value, name)| (Some(value), name)))
            .collect();
    let selected = choices
        .iter()
        .find(|(value, _)| value == current)
        .map_or("Not connected".to_string(), |(_, name)| name.clone());
    let current = current.clone();
    let view = cx.entity().downgrade();
    wide_row(
        label,
        "",
        widgets::dropdown(id, label, selected, cx, move |mut menu| {
            for (value, name) in &choices {
                let view = view.clone();
                let value = value.clone();
                menu = menu.item(
                    widgets::dropdown_option(name.clone(), value == current).on_click(
                        move |_, window, cx| {
                            let value = value.clone();
                            view.update(cx, |this, cx| {
                                this.set_voice_prefs(|p| set(p, value), window, cx)
                            })
                            .ok();
                        },
                    ),
                );
            }
            menu
        }),
        stacked,
        cx,
    )
}

impl SettingsView {
    fn navigation(&self, icons_only: bool, cx: &Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let row = |icon: IconName, label: &'static str, selected: bool| {
            h_flex()
                .relative()
                .w_full()
                .gap(space::SM)
                .when(icons_only, |el| el.justify_center())
                .child(
                    div()
                        .text_color(if selected {
                            colors.accent
                        } else {
                            colors.secondary
                        })
                        .child(icon),
                )
                .when(!icons_only, |row| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .type_role(Type::Navigation)
                            .text_color(if selected {
                                colors.heading
                            } else {
                                colors.body
                            })
                            .child(label),
                    )
                })
        };
        let mut nav = v_flex()
            .id("settings-navigation")
            .role(gpui::Role::Navigation)
            .aria_label("Settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.navigation_scroll)
            .p(space::SM)
            .when(self.navigation_scroll.max_offset().y > px(0.), |nav| {
                nav.pr(px(16.))
            })
            .gap(ui(2.));
        for page in self.pages() {
            #[cfg(any(windows, test))]
            if page == Page::Server
                && let Some(button) = crate::app::updates::settings_button(self.voice(cx), cx)
            {
                nav = nav.child(HoverButton(
                    "desktop-updates",
                    button
                        .px(space::SM)
                        .h(size::CHANNEL_ROW)
                        .child(row(IconName::RefreshCw, "Desktop updates", false))
                        .when(icons_only, |b| b.tooltip("Desktop updates")),
                ));
            }
            let draft = self.has_draft(page, cx);
            if page == Page::Server {
                nav = nav.child(div().my(space::SM).h(px(1.)).flex_none().bg(colors.rule));
                if !icons_only {
                    nav = nav.child(
                        h_flex()
                            .px(space::SM)
                            .py(space::SM)
                            .gap(space::MD)
                            .flex_none()
                            .child(self.server_logo(38., cx))
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .type_role(Type::Navigation)
                                            .text_color(colors.heading)
                                            .child(self.state.server.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .type_role(Type::Caption)
                                            .text_color(colors.secondary)
                                            .child("Server settings"),
                                    ),
                            ),
                    );
                }
            }
            #[cfg(debug_assertions)]
            if !icons_only && page == Page::Library {
                nav = nav.child(
                    div()
                        .px(space::SM)
                        .pt(space::LG)
                        .pb(space::XS)
                        .type_role(Type::Section)
                        .text_color(colors.secondary)
                        .child("Developer"),
                );
            }
            if !icons_only && page == Page::Account {
                nav = nav.child(
                    div()
                        .px(space::SM)
                        .pt(space::SM)
                        .pb(space::XS)
                        .type_role(Type::Section)
                        .text_color(colors.secondary)
                        .child("User settings"),
                );
            }
            let selected = self.page == page;
            let button = widgets::button(SharedString::from(format!("page-{}", page.label())))
                .px(if icons_only { space::XS } else { space::SM })
                .h(if icons_only {
                    size::CHANNEL_ROW
                } else {
                    ui(38.)
                })
                .debug_selector(move || format!("page-{}", page.label()))
                .accessibility_label(if draft {
                    format!("{}, unsaved changes", page.label())
                } else {
                    page.label().to_string()
                })
                .toggled(selected)
                .when(selected, |b| b.bg(colors.selected))
                .child(row(page.icon(), page.label(), selected).when(draft, |row| {
                    row.child(
                        div()
                            .when(icons_only, |dot| dot.absolute().right_0().top_0())
                            .flex_none()
                            .size(ui(7.))
                            .rounded_full()
                            .bg(colors.accent)
                            .debug_selector(move || format!("draft-{}", page.label())),
                    )
                }))
                .when(icons_only, |b| {
                    b.tooltip(if draft {
                        format!("{} · Unsaved changes", page.label())
                    } else {
                        page.label().to_string()
                    })
                })
                .when(!icons_only && draft, |b| b.tooltip("Unsaved changes"))
                .on_click(cx.listener(move |this, _, window, cx| this.open(page, window, cx)));
            nav = if selected {
                nav.child(
                    button.custom(
                        ButtonCustomVariant::new(cx)
                            .hover(colors.selected)
                            .active(colors.selected),
                    ),
                )
            } else {
                nav.child(HoverButton(page.label(), button))
            };
        }
        nav
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let page = self.page;
        let progress = crate::theme::entrance(&mut self.page_changed, 120, window, cx);
        let zoom = cx.theme().font_size / crate::theme::zoom_size(100);
        let width = window.viewport_size().width / zoom;
        let icons_only = width < px(540.);
        let chat_handle = self.chat.upgrade().unwrap();
        let chat = chat_handle.read(cx);
        let limit = Panel::Settings.limit(width - px(420.));
        let nav_width = if icons_only {
            px(56.)
        } else {
            chat.settings_width.min(limit)
        };
        let content_width = width - nav_width;
        let compact = content_width < px(558.);
        let inset = if compact { space::LG } else { space::XL };
        let stacked = content_width - if compact { px(32.) } else { px(48.) } < px(510.);
        let footer_call = chat.voice.read(cx).channel_id.filter(|_| icons_only);
        let windows_frame = crate::app::windows_frame(window, cx);
        let sidebar = v_flex()
            .debug_selector(|| "settings-sidebar".into())
            .relative()
            .w(nav_width * zoom)
            .h_full()
            .flex_none()
            .bg(colors.navigation)
            .child(crate::app::sidebar_header(
                (!icons_only).then_some("Settings"),
                HoverButton(
                    "settings-back",
                    widgets::icon_button("close-settings", IconName::ArrowLeft, "Back to chat")
                        .with_size(gpui_component::Size::Medium)
                        .debug_selector(|| "back-to-chat".into())
                        .text_color(colors.secondary)
                        .tooltip("Back to chat (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                ),
                window,
                cx,
            ))
            .child(self.navigation(icons_only, cx))
            .child(Scrollbar::vertical(&self.navigation_scroll))
            .when(!icons_only, |el| {
                el.child(chat.render_voice_panel(window, cx))
            })
            .when(limit > Panel::Settings.min(), |el| {
                el.child(Panel::Settings.handle(nav_width, limit, self.chat.clone(), cx))
            });
        let content = match page {
            Page::Account => self.render_account(content_width < px(742.), cx),
            Page::Appearance => self.render_appearance(stacked, cx),
            Page::Voice => self.render_voice(stacked, cx),
            Page::Server => self.render_server(cx),
            Page::Access => self.render_access(stacked, cx),
            Page::Storage => self.render_storage(stacked, cx),
            Page::Channels => self.render_channels(content_width < px(592.), cx),
            Page::Roles => self.render_roles(compact, cx),
            Page::Invites => self.render_invites(cx),
            Page::Emoji => self.render_emoji(cx),
            #[cfg(debug_assertions)]
            Page::Library => self
                .library
                .as_ref()
                .unwrap()
                .update(cx, |library, cx| library.settings_body(stacked, window, cx)),
        };
        self.reveal_editor = false;
        // The inline editors already track their lists to reveal the expanded row.
        let rows = match page {
            Page::Channels => Some(&self.channel_scroll),
            Page::Roles => Some(&self.role_scroll),
            _ => None,
        };
        let scroll = rows.cloned().unwrap_or_else(|| {
            window
                .use_keyed_state(page.label(), cx, |_, _| gpui::ScrollHandle::new())
                .read(cx)
                .clone()
        });
        let max_width = ui(if page == Page::Account { 800. } else { 736. });
        let subtitle = match page {
            Page::Server => Some("How your server looks to members."),
            Page::Access => Some("Registration changes take effect immediately for new sign-ups."),
            Page::Emoji => Some("Custom reactions for everyone on the server."),
            Page::Storage => {
                Some("Control uploads and decide what happens when the server fills up.")
            }
            _ => None,
        };
        let actions = match page {
            Page::Account => self.profile_actions(cx),
            Page::Appearance => self.appearance_actions(cx),
            Page::Voice if self.has_draft(page, cx) => Some(self.shortcut_actions(cx)),
            Page::Server if self.has_draft(page, cx) => Some(self.server_actions(cx)),
            Page::Storage => self.storage_actions(cx),
            Page::Roles | Page::Channels => self.admin_actions(cx),
            _ => None,
        };
        // Keep the release delay in view when the shortcut bar takes space
        // from a page already scrolled to the bottom.
        if page == Page::Voice && actions.is_some() && scroll.offset().y <= -scroll.max_offset().y {
            scroll.scroll_to_bottom();
        }
        let focused = actions
            .as_ref()
            .and_then(|_| self.inputs.focused_draft_bounds(window, cx));
        let main = v_flex()
            .when_some(focused, |main, previous| {
                // Reveal the editor after a save bar, a resize or a growing bio
                // changes the layout. Leave manual scrolling alone.
                let scroll = scroll.clone();
                let old_size = scroll.bounds().size;
                let settings = cx.entity();
                main.on_children_prepainted(move |_, window, cx| {
                    let Some(field) = settings.read(cx).inputs.focused_draft_bounds(window, cx)
                    else {
                        return;
                    };
                    let viewport = scroll.bounds();
                    if viewport.size == old_size && field.size == previous.size {
                        return;
                    }
                    // Input bounds cover the text, not its padding and focus ring.
                    let margin = resolve(space::LG, cx);
                    let delta = (viewport.bottom() - field.bottom() - margin).min(px(0.))
                        + (viewport.top() - field.top() + margin).max(px(0.));
                    if delta != px(0.) {
                        scroll.set_offset(scroll.offset() + gpui::point(px(0.), delta));
                        window.request_animation_frame();
                    }
                })
            })
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(colors.chat)
            .border_l_1()
            .border_color(colors.rule)
            .overflow_hidden()
            .child(
                crate::app::main_header(window, cx)
                    .pl(inset)
                    .type_role(Type::Title)
                    .text_color(colors.heading)
                    .gap(space::SM)
                    .child(div().flex_1().min_w_0().truncate().child(page.label()))
                    .when(!windows_frame, |el| {
                        el.pr(space::SM).child(
                            widgets::icon_button(
                                "dismiss-settings",
                                gpui_component::IconName::Close,
                                "Close settings",
                            )
                            .with_size(gpui_component::Size::Medium)
                            .tooltip("Close settings (Esc)")
                            .text_color(colors.secondary)
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                        )
                    }),
            )
            .child(
                v_flex()
                    .relative()
                    .id(page.label())
                    .debug_selector(|| "settings-viewport".into())
                    .opacity(0.5 + 0.5 * progress)
                    .role(gpui::Role::Group)
                    .aria_label(page.label())
                    .flex_1()
                    .min_h_0()
                    .when(rows.is_some(), |el| el.my(inset))
                    .child(
                        div()
                            .id("settings-body")
                            .h_full()
                            .px(inset)
                            .when(rows.is_none(), |el| {
                                el.py(inset).overflow_y_scroll().track_scroll(&scroll)
                            })
                            .child(
                                div()
                                    .when(rows.is_some(), |el| el.h_full())
                                    .mx_auto()
                                    .max_w(max_width)
                                    .when_some(subtitle, |el, detail| {
                                        el.child(page_description(detail, cx).mb(space::XL))
                                    })
                                    .child(content),
                            ),
                    )
                    .child(Scrollbar::vertical(&scroll).viewport_from_layout()),
            )
            .when_some(actions, |el, bar| {
                el.child(
                    div()
                        .flex_none()
                        .px(inset)
                        .pb(space::LG)
                        .child(bar.max_w(max_width).mx_auto()),
                )
            })
            .when_some(footer_call, |el, id| {
                // Leave room for the form above the fixed draft actions.
                let chat = chat_handle.read(cx);
                el.child(
                    h_flex()
                        .flex_none()
                        .px(space::LG)
                        .py(space::SM)
                        .gap(space::SM)
                        .bg(colors.navigation)
                        .child(chat.voice_status(id, true, cx))
                        .child(chat.call_controls(id, content_width - px(160.), window, cx)),
                )
            });
        h_flex()
            .size_full()
            .bg(colors.navigation)
            .type_role(Type::Label)
            .text_color(colors.body)
            .track_focus(&self.focus)
            .key_context("Settings")
            .capture_action(
                cx.listener(|this, _: &gpui_component::input::Escape, window, cx| {
                    if this
                        .inputs
                        .push_release_delay
                        .focus_handle(cx)
                        .is_focused(window)
                    {
                        this.delay.update(cx, |delay, cx| delay.revert(window, cx));
                        this.focus.focus(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            // A nested control (such as the library composer) gets first refusal.
            .on_action(
                cx.listener(|this, _: &gpui_component::input::Escape, window, cx| {
                    this.close(window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(sidebar)
            .child(main)
    }
}
