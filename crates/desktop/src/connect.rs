//! Server setup and sign-in: the server URL and its `/info`, then Sign in or
//! Create account with the join password and an invite, then the 2FA code or
//! a recovery code. Servers without `separate_registration` get their
//! combined login, which registers unknown usernames. Ends by connecting a
//! [`Client`] and emitting [`Connected`].

use std::{path::PathBuf, sync::Arc};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, div, img, prelude::FluentBuilder as _,
};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use ripcord_client::{
    Auth, Client, Error,
    protocol::{
        ErrorCode, ServerInfo, Tokens, close,
        http::{LoginRequest, LoginResponse, Verify2faRequest},
    },
};

use crate::{
    net, store,
    theme::{Role, TypeStyle as _, palette, radius, space},
};
use ripcord_client::protocol::{self, http::LoginMode};

/// A connected session, handed from sign-in to the chat view.
pub struct Connected {
    pub client: Arc<Client>,
    pub server_url: String,
}

enum Step {
    Server,
    Login(ServerInfo),
    TwoFactor { info: ServerInfo, challenge: String },
}

pub struct ConnectView {
    dir: PathBuf,
    step: Step,
    auth: Option<Auth>,
    pub url: Entity<InputState>,
    pub identity: Entity<InputState>,
    pub password: Entity<InputState>,
    pub server_password: Entity<InputState>,
    pub invite: Entity<InputState>,
    pub code: Entity<InputState>,
    recovery: bool,
    /// Create account rather than Sign in, on servers that tell them apart.
    register: bool,
    busy: bool,
    error: Option<SharedString>,
    /// The error is about the username being unknown or taken, so the
    /// other choice may be what the user meant.
    offer_switch: bool,
    _subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<Connected> for ConnectView {}

/// A message for the user from a failed call.
pub fn describe(error: &Error) -> String {
    match error {
        Error::Api(body) if body.code == ErrorCode::Forbidden => forbidden(&body.message),
        Error::Api(body) => body.message.clone(),
        Error::Http(_) => "Could not reach the server. Check the address.".into(),
        Error::Closed(Some(info)) if info.code == close::BANNED => {
            format!("You are banned: {}", info.reason)
        }
        Error::Closed(Some(info)) if !info.reason.is_empty() => info.reason.clone(),
        other => other.to_string(),
    }
}

/// The server refuses with `Missing channel permission VIEW_CHANNEL`;
/// people read what they could not do.
fn forbidden(message: &str) -> String {
    let Some(names) = message
        .strip_prefix("Missing channel permission ")
        .or_else(|| message.strip_prefix("Missing permission "))
    else {
        return message.to_owned();
    };
    match names {
        "VIEW_CHANNEL" => "You don\u{2019}t have access to this channel.".into(),
        "JOIN" => "You don\u{2019}t have permission to join this channel.".into(),
        "WEBCAM" => "You don\u{2019}t have permission to use your camera here.".into(),
        names => format!(
            "You don\u{2019}t have permission to {}.",
            names.to_lowercase().replace('_', " ")
        ),
    }
}

/// Adds `http://` to a bare host, as people type `chat.example.com:4991`.
fn normalize_url(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if url.contains("://") {
        url.to_string()
    } else {
        format!("http://{url}")
    }
}

impl ConnectView {
    /// Starts at the server step with `server_url` filled in, showing
    /// `error` if there is one (such as why the last session ended).
    pub fn new(
        dir: PathBuf,
        server_url: Option<String>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            |placeholder: &str, masked: bool, window: &mut Window, cx: &mut Context<Self>| {
                let placeholder = placeholder.to_string();
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .masked(masked)
                })
            };
        let url = input("chat.example.com", false, window, cx);
        if let Some(server_url) = &server_url {
            url.update(cx, |state, cx| {
                state.set_value(server_url.clone(), window, cx)
            });
        }
        let identity = input("", false, window, cx);
        let password = input("", true, window, cx);
        let server_password = input("Shared by the server owner", true, window, cx);
        let invite = input("From a server member", false, window, cx);
        let code = input("", false, window, cx);

        // Enter submits whichever step is showing.
        let _subscriptions = [&url, &identity, &password, &server_password, &invite, &code]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit(window, cx);
                    }
                })
            })
            .collect();
        url.update(cx, |state, cx| state.focus(window, cx));

        Self {
            dir,
            step: Step::Server,
            auth: None,
            url,
            identity,
            password,
            server_password,
            invite,
            code,
            recovery: false,
            register: false,
            busy: false,
            error: error.map(Into::into),
            offer_switch: false,
            _subscriptions,
        }
    }

    /// The step's name, for tests: `server`, `login`, or `2fa`.
    pub fn step(&self) -> &'static str {
        match self.step {
            Step::Server => "server",
            Step::Login(_) => "login",
            Step::TwoFactor { .. } => "2fa",
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn set_recovery(&mut self, recovery: bool, cx: &mut Context<Self>) {
        self.recovery = recovery;
        self.error = None;
        cx.notify();
    }

    /// Whether the login step offers Sign in and Create account separately.
    pub fn has_choice(&self) -> bool {
        matches!(&self.step, Step::Login(info) if info.separate_registration)
    }

    /// Chooses Create account (`true`) or Sign in.
    pub fn set_register(&mut self, register: bool, cx: &mut Context<Self>) {
        self.register = register;
        self.error = None;
        self.offer_switch = false;
        cx.notify();
    }

    /// Runs the current step: fetch `/info`, log in, or verify the code.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match &self.step {
            Step::Server => self.fetch_info(window, cx),
            Step::Login(info) => {
                let mode = info.separate_registration.then_some(if self.register {
                    LoginMode::Register
                } else {
                    LoginMode::SignIn
                });
                let request = LoginRequest {
                    identity: self.identity.read(cx).value().trim().to_string(),
                    password: self.password.read(cx).value().to_string(),
                    invite: Some(self.invite.read(cx).value().trim().to_string())
                        .filter(|invite| !invite.is_empty() && mode != Some(LoginMode::SignIn)),
                    server_password: info
                        .has_password
                        .then(|| self.server_password.read(cx).value().to_string()),
                    mode,
                };
                self.login(request, window, cx);
            }
            Step::TwoFactor { challenge, .. } => {
                let request = Verify2faRequest {
                    challenge_token: challenge.clone(),
                    code: self.code.read(cx).value().trim().to_string(),
                    is_recovery_code: self.recovery,
                };
                self.verify(request, window, cx);
            }
        }
    }

    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = Step::Server;
        self.error = None;
        self.offer_switch = false;
        self.recovery = false;
        self.url.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn fetch_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url.read(cx).value();
        if url.trim().is_empty() {
            return;
        }
        let auth = Auth::new(&normalize_url(&url));
        let info = net::spawn(cx, {
            let auth = auth.clone();
            async move { auth.info().await }
        });
        self.start(cx);
        cx.spawn_in(window, async move |this, cx| {
            let info = info.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match info {
                    Ok(info) => {
                        this.auth = Some(auth);
                        this.step = Step::Login(info);
                        this.identity
                            .update(cx, |state, cx| state.focus(window, cx));
                    }
                    Err(error) => this.error = Some(describe(&error).into()),
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn login(&mut self, request: LoginRequest, window: &mut Window, cx: &mut Context<Self>) {
        let Some(auth) = self.auth.clone() else {
            return;
        };
        let response = net::spawn(cx, async move { auth.login(&request).await });
        self.start(cx);
        cx.spawn_in(window, async move |this, cx| {
            let response = response.await;
            this.update_in(cx, |this, window, cx| match response {
                Ok(LoginResponse::Ok(tokens)) => this.finish(tokens, cx),
                Ok(LoginResponse::TwoFactorRequired { challenge_token }) => {
                    let Step::Login(info) = std::mem::replace(&mut this.step, Step::Server) else {
                        return;
                    };
                    this.busy = false;
                    this.step = Step::TwoFactor {
                        info,
                        challenge: challenge_token,
                    };
                    this.code.update(cx, |state, cx| state.focus(window, cx));
                    cx.notify();
                }
                Err(error) => this.fail(&error, cx),
            })
        })
        .detach();
    }

    fn verify(&mut self, request: Verify2faRequest, _: &mut Window, cx: &mut Context<Self>) {
        let Some(auth) = self.auth.clone() else {
            return;
        };
        let tokens = net::spawn(cx, async move { auth.verify_2fa(&request).await });
        self.start(cx);
        cx.spawn(async move |this, cx| {
            let tokens = tokens.await;
            this.update(cx, |this, cx| match tokens {
                Ok(tokens) => this.finish(tokens, cx),
                Err(error) => this.fail(&error, cx),
            })
        })
        .detach();
    }

    /// Connects with fresh tokens and saves them, then hands over the
    /// session.
    fn finish(&mut self, tokens: Tokens, cx: &mut Context<Self>) {
        let Some(auth) = self.auth.clone() else {
            return;
        };
        let server_url = auth.base_url().to_string();
        let dir = self.dir.clone();
        let connected = connect(auth, tokens, dir, cx);
        cx.spawn(async move |this, cx| {
            let connected = connected.await;
            this.update(cx, |this, cx| match connected {
                Ok(client) => {
                    this.busy = false;
                    cx.emit(Connected { client, server_url });
                }
                Err(error) => this.fail(&error, cx),
            })
        })
        .detach();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        self.offer_switch = false;
        cx.notify();
    }

    fn fail(&mut self, error: &Error, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(describe(error).into());
        self.offer_switch = match error {
            Error::Api(body) if body.field.as_deref() == Some("identity") => matches!(
                body.code,
                protocol::ErrorCode::NotFound | protocol::ErrorCode::Conflict
            ),
            _ => false,
        };
        cx.notify();
    }
}

/// Connects a client with `tokens` and saves the tokens it ends up with,
/// whether or not connecting worked, since connecting may refresh them.
pub fn connect(
    auth: Auth,
    tokens: Tokens,
    dir: PathBuf,
    cx: &gpui::App,
) -> impl Future<Output = Result<Arc<Client>, Error>> + use<> {
    net::spawn(cx, async move {
        let server_url = auth.base_url().to_string();
        let mut tokens = tokens;
        let result = Client::connect(auth, &mut tokens).await;
        let refused =
            matches!(&result, Err(Error::Closed(Some(info))) if info.code == close::UNAUTHORIZED);
        store::save(
            &dir,
            &store::Saved {
                server_url: Some(server_url),
                tokens: (!refused).then_some(tokens),
            },
        );
        result.map(Arc::new)
    })
}

/// The server address without its scheme, as people type it.
fn host(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, rest)| rest)
}

/// A labelled input on a sign-in card.
pub fn field(label: &'static str, input: &Entity<InputState>) -> gpui::Div {
    v_flex()
        .gap(space::XS)
        .child(div().type_role(Role::Label).child(label))
        .child(Input::new(input).aria_label(label))
}

/// Short help under a field.
fn hint(text: impl Into<SharedString>, cx: &App) -> gpui::Div {
    div()
        .type_role(Role::Caption)
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// The dusk scene with a centred card headed by the Ripcord mark, `title`
/// and `subtitle`. Sign-in and the forced password change share it.
pub fn auth_screen(
    title: SharedString,
    subtitle: Option<SharedString>,
    body: impl IntoElement,
    cx: &App,
) -> gpui::Div {
    static DUSK: std::sync::LazyLock<Arc<gpui::Image>> = std::sync::LazyLock::new(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("dusk.png").to_vec(),
        ))
    });
    static MARK: std::sync::LazyLock<Arc<gpui::Image>> = std::sync::LazyLock::new(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("mark.png").to_vec(),
        ))
    });
    let theme = cx.theme();
    let heading = h_flex()
        .gap(space::MD)
        .child(img(MARK.clone()).flex_none().w(crate::ui(36.)))
        .child(
            v_flex()
                .min_w_0()
                .child(
                    div()
                        .type_role(Role::Heading)
                        .text_color(palette(cx).heading)
                        .truncate()
                        .child(title),
                )
                .when_some(subtitle, |el, subtitle| {
                    el.child(
                        div()
                            .type_role(Role::Label)
                            .text_color(theme.muted_foreground)
                            .child(subtitle),
                    )
                }),
        );
    div()
        .size_full()
        .relative()
        .bg(theme.background)
        .text_color(theme.foreground)
        .child(
            img(DUSK.clone())
                .absolute()
                .size_full()
                .object_fit(gpui::ObjectFit::Cover),
        )
        .child(
            div()
                .id("auth-scroll")
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(space::LG)
                .overflow_y_scroll()
                .bg(palette(cx).navigation.opacity(0.4))
                .child(
                    v_flex()
                        .w(crate::ui(420.))
                        .max_w_full()
                        .p(space::XL)
                        .gap(space::LG)
                        .rounded(radius::PANEL)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .shadow_lg()
                        .child(heading)
                        .child(body),
                ),
        )
}

impl ConnectView {
    fn login_form(&self, info: &ServerInfo, cx: &Context<Self>) -> gpui::Div {
        let separate = info.separate_registration;
        let registering = separate && self.register;
        let wants_invite = !info.allow_new_users && (registering || !separate);
        v_flex()
            .gap(space::MD)
            .when(separate, |form| {
                let theme = cx.theme();
                let choice = |id: &'static str, label: &'static str, selected: bool| {
                    Button::new(id)
                        .debug_selector(move || id.into())
                        .flex_1()
                        .label(label)
                        .selected(selected)
                        .when(selected, |b| {
                            b.bg(theme.accent).text_color(theme.foreground)
                        })
                        .when(!selected, |b| b.text_color(theme.muted_foreground))
                };
                form.child(
                    ButtonGroup::new("login-mode")
                        .ghost()
                        .w_full()
                        .p(space::XS)
                        .gap(space::XS)
                        .rounded(radius::CONTROL)
                        .bg(theme.background)
                        .child(choice("mode-sign-in", "Sign in", !self.register))
                        .child(choice("mode-register", "Create account", self.register))
                        .on_click(cx.listener(|this, clicked: &Vec<usize>, _, cx| {
                            this.set_register(clicked.contains(&1), cx)
                        })),
                )
            })
            .child(field("Username", &self.identity))
            .child(field("Password", &self.password))
            .when(info.has_password, |form| {
                form.child(field("Server password", &self.server_password))
            })
            .when(wants_invite, |form| {
                form.child(field(
                    if separate {
                        "Invite code (required)"
                    } else {
                        "Invite code"
                    },
                    &self.invite,
                ))
            })
            .when(!separate, |form| {
                // The server registers any username it doesn't know, so say so.
                form.child(hint(
                    if info.allow_new_users {
                        "This server runs an older Ripcord, so a username it doesn't know \
                         creates a new account. Check the spelling before you continue."
                    } else {
                        "This server runs an older Ripcord, so a username it doesn't know \
                         creates a new account when you add an invite code."
                    },
                    cx,
                ))
            })
    }

    fn code_form(&self, cx: &Context<Self>) -> gpui::Div {
        v_flex()
            .gap(space::MD)
            .child(field(
                if self.recovery {
                    "Recovery code"
                } else {
                    "Authenticator code"
                },
                &self.code,
            ))
            .child(hint(
                if self.recovery {
                    "Each recovery code works once."
                } else {
                    "Enter the 6-digit code from your authenticator app."
                },
                cx,
            ))
            .child(
                Button::new("recovery")
                    .ghost()
                    .small()
                    .self_start()
                    .text_color(cx.theme().primary)
                    .label(if self.recovery {
                        "Use the authenticator instead"
                    } else {
                        "Use a recovery code"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.code.update(cx, |state, cx| {
                            state.set_value("", window, cx);
                            state.focus(window, cx);
                        });
                        this.set_recovery(!this.recovery, cx);
                    })),
            )
    }
}

impl Render for ConnectView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let address = self
            .auth
            .as_ref()
            .map(|auth| host(auth.base_url()).to_string());
        let (title, subtitle, form, submit_label): (
            SharedString,
            Option<SharedString>,
            AnyElement,
            _,
        ) = match &self.step {
            Step::Server => (
                "Connect to Ripcord".into(),
                Some("Enter the address your server owner shared.".into()),
                field("Server address", &self.url).into_any_element(),
                if self.error.is_some() {
                    "Try again"
                } else {
                    "Continue"
                },
            ),
            Step::Login(info) => (
                info.name.clone().into(),
                address.map(Into::into),
                self.login_form(info, cx).into_any_element(),
                if info.separate_registration && self.register {
                    "Create account"
                } else {
                    "Sign in"
                },
            ),
            Step::TwoFactor { info, .. } => (
                "Two-factor sign-in".into(),
                Some(match address {
                    Some(address) => format!("{} · {address}", info.name).into(),
                    None => info.name.clone().into(),
                }),
                self.code_form(cx).into_any_element(),
                "Verify",
            ),
        };
        let switch = (self.offer_switch && self.has_choice()).then(|| {
            Button::new("switch-mode")
                .debug_selector(|| "switch-mode".into())
                .outline()
                .small()
                .label(if self.register {
                    "Sign in instead"
                } else {
                    "Create account"
                })
                .on_click(cx.listener(|this, _, _, cx| this.set_register(!this.register, cx)))
        });
        let theme = cx.theme();
        let error = self.error.clone().map(|error| {
            h_flex()
                .id("sign-in-error")
                .items_start()
                .gap(space::SM)
                .px(space::MD)
                .py(space::SM)
                .rounded(radius::CONTROL)
                .bg(theme.danger.opacity(0.16))
                .type_role(Role::Label)
                .child(
                    Icon::new(IconName::CircleAlert)
                        .small()
                        .flex_none()
                        .mt(crate::ui(2.))
                        .text_color(theme.danger),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(space::SM)
                        .child(error)
                        .children(switch.map(|switch| switch.self_start())),
                )
        });
        let body = v_flex().gap(space::LG).child(form).children(error).child(
            v_flex()
                .gap(space::SM)
                .child(
                    Button::new("submit")
                        .primary()
                        .label(submit_label)
                        .loading(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                )
                .when(!matches!(self.step, Step::Server), |el| {
                    el.child(
                        Button::new("back")
                            .ghost()
                            .label("Change server")
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                }),
        );
        #[cfg(debug_assertions)]
        let body = body.when(matches!(self.step, Step::Server), |body| {
            body.child(crate::library::entry().label("Developer · Component library"))
        });
        auth_screen(title, subtitle, body, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_hosts_get_http() {
        assert_eq!(
            normalize_url(" chat.example.com:4991/ "),
            "http://chat.example.com:4991"
        );
        assert_eq!(
            normalize_url("https://chat.example.com"),
            "https://chat.example.com"
        );
    }
}
