//! Server setup and sign-in: the server URL and its `/info`, then login or
//! registration with the join password and an invite, then the 2FA code or a
//! recovery code. Ends by connecting a [`Client`] and emitting [`Connected`].

use std::{path::PathBuf, sync::Arc};

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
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

use crate::{net, store};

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
    busy: bool,
    error: Option<SharedString>,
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
        let identity = input("Username", false, window, cx);
        let password = input("Password", true, window, cx);
        let server_password = input("Server password", true, window, cx);
        let invite = input("Invite code (optional)", false, window, cx);
        let code = input("123456", false, window, cx);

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
            busy: false,
            error: error.map(Into::into),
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
                let request = LoginRequest {
                    identity: self.identity.read(cx).value().trim().to_string(),
                    password: self.password.read(cx).value().to_string(),
                    invite: Some(self.invite.read(cx).value().trim().to_string())
                        .filter(|invite| !invite.is_empty()),
                    server_password: info
                        .has_password
                        .then(|| self.server_password.read(cx).value().to_string()),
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
        cx.notify();
    }

    fn fail(&mut self, error: &Error, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(describe(error).into());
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

impl Render for ConnectView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(Input::new(input).aria_label(label))
        };
        let (title, subtitle): (SharedString, Option<SharedString>) = match &self.step {
            Step::Server => ("Connect to a server".into(), None),
            Step::Login(info) | Step::TwoFactor { info, .. } => (
                info.name.clone().into(),
                info.description.clone().map(Into::into),
            ),
        };
        let submit_label = match self.step {
            Step::Server => "Continue",
            Step::Login(_) => "Sign in",
            Step::TwoFactor { .. } => "Verify",
        };

        let form = match &self.step {
            Step::Server => v_flex().gap_3().child(field("Server address", &self.url)),
            Step::Login(info) => v_flex()
                .gap_3()
                .child(field("Username", &self.identity))
                .child(field("Password", &self.password))
                .when(info.has_password, |form| {
                    form.child(field("Server password", &self.server_password))
                })
                .child(field("Invite code", &self.invite))
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    if info.allow_new_users {
                        "New usernames register an account."
                    } else {
                        "New accounts need an invite code."
                    },
                )),
            Step::TwoFactor { .. } => v_flex()
                .gap_3()
                .child(field(
                    if self.recovery {
                        "Recovery code"
                    } else {
                        "Authenticator code"
                    },
                    &self.code,
                ))
                .child(
                    Checkbox::new("recovery")
                        .label("Use a recovery code")
                        .checked(self.recovery)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.set_recovery(*checked, cx)
                        })),
                ),
        };

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w(px(380.))
                    .p_6()
                    .gap_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_xl().font_weight(FontWeight::BOLD).child(title))
                            .when_some(subtitle, |el, subtitle| {
                                el.child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(subtitle),
                                )
                            }),
                    )
                    .child(form)
                    .when_some(self.error.clone(), |el, error| {
                        el.child(div().text_sm().text_color(theme.danger).child(error))
                    })
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                Button::new("submit")
                                    .primary()
                                    .label(submit_label)
                                    .loading(self.busy)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.submit(window, cx)),
                                    ),
                            )
                            .when(!matches!(self.step, Step::Server), |el| {
                                el.child(
                                    Button::new("back").ghost().label("Change server").on_click(
                                        cx.listener(|this, _, window, cx| this.back(window, cx)),
                                    ),
                                )
                            }),
                    ),
            )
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
