use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

use anyhow::{Context, Result, anyhow, bail};
use ripcord_client::{
    Auth, Client, Error, Status,
    protocol::{
        ChannelKind, Empty, ErrorCode, Event, Method, PresenceStatus, close,
        http::{LoginMode, LoginResponse, Verify2faRequest},
        methods::*,
        voice::{VoiceJoin, VoiceJoinParams, VoiceLeave},
    },
};

use crate::{
    Env,
    support::{
        connect, ensure, expect_err, fresh_totp_code, login, login_request, password_for,
        start_server, test_password, totp_code, wait_closed, wait_for, wait_until,
    },
};

const OWNER: &str = "olive";

/// A 307 preserves POST bodies and custom headers in a redirect-following client.
pub async fn reject_redirects() -> Result<()> {
    use axum::{Router, response::Redirect};
    use tokio::net::TcpListener;

    let other = TcpListener::bind("127.0.0.1:0").await?;
    let location = format!("http://{}/elsewhere", other.local_addr()?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let auth = Auth::new(&format!("http://{}", listener.local_addr()?));
    let target = location.clone();
    let router = Router::new().fallback(move || async move { Redirect::temporary(&target) });
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let file = format!("{}/public/test?accessToken=dummy", auth.base_url());
    tokio::select! {
        _ = other.accept() => bail!("a redirect reached another origin"),
        result = async {
            ensure(matches!(auth.login(&login_request("dummy", &test_password())).await, Err(Error::Protocol(_))), "login followed redirect")?;
            ensure(matches!(auth.refresh("dummy").await, Err(Error::Protocol(_))), "refresh followed redirect")?;
            ensure(matches!(auth.upload("dummy", "file", vec![1]).await, Err(Error::Protocol(_))), "upload followed redirect")?;
            ensure(matches!(auth.download(&file).await, Err(Error::Protocol(_))), "file followed redirect")?;
            ensure(auth.download(&location).await.is_err(), "foreign file fetched")?;
            ensure(auth.connect("dummy").await.is_err(), "chat followed redirect")
        } => { server.abort(); result }
    }
}

/// A method no server has, to check unknown methods fail cleanly.
struct NoSuchMethod;
impl Method for NoSuchMethod {
    const NAME: &'static str = "e2e.noSuchMethod";
    type Params = Empty;
    type Output = Empty;
}

pub async fn register_and_login(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let info = auth.info().await?;
    ensure(
        info.allow_new_users && !info.has_password,
        format!("unexpected fresh server info: {info:?}"),
    )?;

    let password = test_password();
    login(&auth, "ann", &password).await?;
    let (_, _, ready, _) = connect(&auth, "ANN", &password).await?;
    ensure(
        ready.me.identity == "ann"
            && ready
                .members
                .iter()
                .any(|m| m.id == ready.me.id && m.name == "ann"),
        "legacy combined login preserved username and profile",
    )?;
    let (_, _, ready, _) = connect(&auth, "021-555-0199", &test_password()).await?;
    ensure(
        ready
            .members
            .iter()
            .any(|m| m.id == ready.me.id && m.name == "RipcordUser"),
        "registration without a display name exposed a phone number",
    )?;
    let wrong = expect_err(
        auth.login(&login_request("Ann", &test_password())).await,
        ErrorCode::Unauthorized,
    )?;
    ensure(
        wrong.field.as_deref() == Some("password"),
        "wrong password names the password field",
    )?;
    expect_err(
        auth.login(&login_request("ann", &password[..3])).await,
        ErrorCode::BadRequest,
    )?;
    Ok(())
}

pub async fn websocket_ready(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, bea, ready, mut bea_events) = connect(&auth, "bea", &test_password()).await?;
    ensure(
        ready.me.identity == "bea" && !ready.me.must_change_password,
        "ready.me is bea",
    )?;
    let channels: Vec<&str> = ready.channels.iter().map(|c| c.name.as_str()).collect();
    ensure(
        channels
            == [
                "General Text",
                "General Voice",
                "General Text 2",
                "General Voice 2",
            ],
        format!("seeded channels in ready: {channels:?}"),
    )?;
    ensure(ready.categories.len() == 2, "two seeded categories")?;
    let roles: Vec<&str> = ready.roles.iter().map(|r| r.name.as_str()).collect();
    ensure(
        roles == ["Owner", "Member"],
        format!("seeded roles: {roles:?}"),
    )?;
    let me = ready.members.iter().find(|m| m.id == ready.me.id);
    ensure(
        me.is_some_and(|m| m.status == PresenceStatus::Online && m.role_ids == [2]),
        format!("bea is an online Member in ready: {me:?}"),
    )?;

    // Events after ready are numbered from 2 without gaps.
    let cid_tokens = login(&auth, "cid", &test_password()).await?;
    let mut expected_seq = 2;
    let cid_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(frame) = bea_events.next().await else {
                bail!("bea's connection closed")
            };
            ensure(
                frame.seq == expected_seq,
                format!("seq {} after {}", frame.seq, expected_seq - 1),
            )?;
            expected_seq += 1;
            if let Event::UserCreated(member) = frame.event {
                return Ok(member.id);
            }
        }
    })
    .await??;

    let (cid, _, cid_events) = auth.connect(&cid_tokens.token).await?;
    wait_for(&mut bea_events, |e| match e {
        Event::UserPresence(p) if p.user_id == cid_id && p.status == PresenceStatus::Online => {
            Some(())
        }
        _ => None,
    })
    .await?;
    drop((cid, cid_events));
    wait_for(&mut bea_events, |e| match e {
        Event::UserPresence(p) if p.user_id == cid_id && p.status == PresenceStatus::Offline => {
            Some(())
        }
        _ => None,
    })
    .await?;

    expect_err(
        bea.request::<NoSuchMethod>(Empty {}).await,
        ErrorCode::UnknownMethod,
    )?;
    match auth.connect("not-a-token").await {
        Err(Error::Closed(Some(info))) if info.code == close::UNAUTHORIZED => Ok(()),
        other => bail!(
            "a bad token should close with UNAUTHORIZED, got {:?}",
            other.map(|_| ())
        ),
    }
}

pub async fn owner_setup(url: &str) -> Result<ripcord_client::protocol::Tokens> {
    use ripcord_e2e::setup;
    let auth = Auth::new(url);
    ensure(
        !auth.info().await?.allow_new_users,
        "fresh servers require invites",
    )?;
    let register = |identity: &str, code: Option<&str>| {
        let mut req = login_request(identity, &test_password());
        req.mode = Some(LoginMode::Register);
        req.invite = code.map(str::to_owned);
        req
    };
    let replaced = crate::owner_code("fresh")?;
    let code = crate::owner_code("fresh")?;
    for invite in [None, Some(replaced.as_str())] {
        expect_err(
            auth.login(&register(OWNER, invite)).await,
            ErrorCode::Forbidden,
        )?;
    }
    let first = setup::owner(&auth, &code, OWNER, &test_password()).await?;
    expect_err(
        auth.login(&register("replay", Some(&code))).await,
        ErrorCode::Forbidden,
    )?;
    let (olive, ready, _) = auth.connect(&first.token).await?;
    let original_id = ready.me.id;
    olive
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            password: Some("forgotten-join-password".into()),
            ..Default::default()
        })
        .await?;
    drop(olive);

    // With no signed-in Owner or invite, the operator can restore the same
    // account without opening registration or replacing its history.
    let recovery = crate::owner_code("fresh")?;
    expect_err(
        auth.login(&register(OWNER, Some(&code))).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        auth.login(&register(OWNER, Some(&recovery))).await,
        ErrorCode::Conflict,
    )?;
    let rescue_password = test_password();
    let rescue = setup::owner(&auth, &recovery, "rescue", &rescue_password).await?;
    let (helper, ready, _) = auth.connect(&rescue.token).await?;
    let helper_id = ready.me.id;
    helper
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            password: Some(String::new()),
            ..Default::default()
        })
        .await?;
    for invite in [None, Some(recovery.as_str())] {
        expect_err(
            auth.login(&register("replay", invite)).await,
            ErrorCode::Forbidden,
        )?;
    }
    let setup = helper
        .request::<TotpSetup>(PasswordParams {
            password: rescue_password.clone(),
        })
        .await?;
    let mut used = vec![];
    helper
        .request::<TotpConfirm>(TotpConfirmParams {
            setup_token: setup.setup_token,
            code: fresh_totp_code(&setup.secret, &mut used).await?,
        })
        .await?;
    let temporary = test_password();
    let reset = |code: &str| ResetPasswordParams {
        target: OwnerResetParams {
            user_id: original_id,
            owner_password: rescue_password.clone(),
            owner_code: code.into(),
        },
        new_password: temporary.clone(),
    };
    expect_err(
        helper.request::<ResetUserPassword>(reset("")).await,
        ErrorCode::BadRequest,
    )?;
    let totp = fresh_totp_code(&setup.secret, &mut used).await?;
    helper.request::<ResetUserPassword>(reset(&totp)).await?;
    helper
        .request::<ResetUserPassword>(reset(&setup.recovery_codes[0]))
        .await?;
    expect_err(
        helper
            .request::<ResetUserPassword>(reset(&setup.recovery_codes[0]))
            .await,
        ErrorCode::BadRequest,
    )?;
    expect_err(
        auth.refresh(&first.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    let (_, locked, ready, _) = connect(&auth, OWNER, &temporary).await?;
    ensure(
        ready.me.must_change_password,
        "reset requires a new password",
    )?;
    let tokens = locked
        .request::<ChangePassword>(ChangePasswordParams {
            current_password: temporary,
            new_password: password_for(OWNER),
        })
        .await?;
    let (restored, ready, _) = auth.connect(&tokens.token).await?;
    ensure(
        ready.me.id == original_id && !ready.server.allow_new_users,
        "same account, still closed",
    )?;
    restored
        .request::<DeleteUser>(UserIdParams { user_id: helper_id })
        .await?;
    setup::open(&auth, &tokens).await?;
    let (_, observer, _, _) = connect(&auth, "obi", &test_password()).await?;
    expect_err(
        observer
            .request::<ClaimOwnership>(ClaimOwnershipParams { token: code })
            .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        observer
            .request::<UpdateServerSettings>(UpdateServerSettingsParams::default())
            .await,
        ErrorCode::Forbidden,
    )?;
    Ok(tokens)
}

pub async fn join_password_and_invites(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (olive, _, mut olive_events) = auth.connect(&env.owner.token).await?;

    let info = olive
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            password: Some("let-me-in".into()),
            ..Default::default()
        })
        .await?;
    ensure(info.has_password, "the server reports its join password")?;
    wait_for(&mut olive_events, |e| {
        matches!(e, Event::ServerUpdated(s) if s.has_password).then_some(())
    })
    .await?;

    let with_password = |identity: &str, server_password: Option<&str>| {
        let mut request = login_request(identity, &password_for(identity));
        request.server_password = server_password.map(Into::into);
        request
    };
    let missing = expect_err(
        auth.login(&with_password("jo", None)).await,
        ErrorCode::Forbidden,
    )?;
    ensure(
        missing.field.as_deref() == Some("serverPassword"),
        "a missing join password names its field",
    )?;
    expect_err(
        auth.login(&with_password("jo", Some("wrong"))).await,
        ErrorCode::Forbidden,
    )?;
    let LoginResponse::Ok(jo) = auth.login(&with_password("jo", Some("let-me-in"))).await? else {
        bail!("jo has no 2FA");
    };
    for (identity, mode) in [("jo", LoginMode::SignIn), ("joy", LoginMode::Register)] {
        let mut request = with_password(identity, None);
        request.mode = Some(mode);
        let missing = expect_err(auth.login(&request).await, ErrorCode::Forbidden)?;
        ensure(
            missing.field.as_deref() == Some("serverPassword"),
            format!("{mode:?} needs the join password"),
        )?;
    }

    olive
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            password: Some(String::new()),
            allow_new_users: Some(false),
            ..Default::default()
        })
        .await?;
    let info = auth.info().await?;
    ensure(
        !info.has_password && !info.allow_new_users,
        format!("settings applied: {info:?}"),
    )?;

    let with_invite = |identity: &str, invite: &str| {
        let mut request = login_request(identity, &password_for(identity));
        request.invite = Some(invite.into());
        request
    };
    let closed = expect_err(
        auth.login(&login_request("ivy", &password_for("ivy")))
            .await,
        ErrorCode::Forbidden,
    )?;
    ensure(
        closed.field.as_deref() == Some("invite"),
        "closed registration names the invite field",
    )?;
    let revoked = olive
        .request::<CreateInvite>(CreateInviteParams::default())
        .await?;
    olive
        .request::<DeleteInvite>(InviteIdParams {
            invite_id: revoked.id,
        })
        .await?;
    expect_err(
        auth.login(&with_invite("ivy", &revoked.code)).await,
        ErrorCode::Forbidden,
    )?;
    let invite = olive
        .request::<CreateInvite>(CreateInviteParams::default())
        .await?;
    ensure(
        invite.max_uses == Some(1) && invite.expires_at == Some(invite.created_at + 604_800_000),
        "default invites last seven days and grant one use",
    )?;
    let mut register = login_request("ivy", &password_for("ivy"));
    register.mode = Some(LoginMode::Register);
    let closed = expect_err(auth.login(&register).await, ErrorCode::Forbidden)?;
    ensure(
        closed.field.as_deref() == Some("invite"),
        "Create account on a closed server names the invite field",
    )?;
    // Sign in with an invite neither registers nor spends it.
    let mut sign_in = with_invite("ivy", &invite.code);
    sign_in.mode = Some(LoginMode::SignIn);
    expect_err(auth.login(&sign_in).await, ErrorCode::NotFound)?;
    register.invite = Some(invite.code.clone());
    auth.login(&register).await?;
    let used_up = expect_err(
        auth.login(&with_invite("ike", &invite.code)).await,
        ErrorCode::Forbidden,
    )?;
    ensure(used_up.message.contains("maximum uses"), used_up.message)?;
    let past = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64
        - 1000;
    olive
        .request::<CreateInvite>(CreateInviteParams {
            code: Some("e2e-expired".into()),
            expires_at: Some(past),
            ..Default::default()
        })
        .await?;
    let expired = expect_err(
        auth.login(&with_invite("ike", "e2e-expired")).await,
        ErrorCode::Forbidden,
    )?;
    ensure(expired.message.contains("expired"), expired.message)?;
    let unknown = expect_err(
        auth.login(&with_invite("ike", "no-such-invite")).await,
        ErrorCode::Forbidden,
    )?;
    ensure(unknown.message.contains("not found"), unknown.message)?;
    login(&auth, "jo", &password_for("jo")).await?;

    expect_err(
        olive
            .request::<CreateInvite>(CreateInviteParams {
                code: Some(invite.code),
                ..Default::default()
            })
            .await,
        ErrorCode::Conflict,
    )?;
    let (jo_conn, _, _) = auth.connect(&jo.token).await?;
    expect_err(
        jo_conn
            .request::<CreateInvite>(CreateInviteParams::default())
            .await,
        ErrorCode::Forbidden,
    )?;

    olive
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            allow_new_users: Some(true),
            ..Default::default()
        })
        .await?;
    Ok(())
}

/// Sign in never registers and Create account never signs in. The join
/// password and invite checks for both are in `join_password_and_invites`.
pub async fn separate_sign_in_and_registration(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    ensure(
        auth.info().await?.separate_registration,
        "the server advertises separate registration",
    )?;
    let request = |identity: &str, mode: LoginMode| {
        let mut request = login_request(identity, &test_password());
        request.mode = Some(mode);
        request
    };

    let unknown = expect_err(
        auth.login(&request("sid", LoginMode::SignIn)).await,
        ErrorCode::NotFound,
    )?;
    ensure(
        unknown.field.as_deref() == Some("identity"),
        "an unknown username names the identity field",
    )?;
    let mut signup = request("sid", LoginMode::Register);
    signup.display_name = Some("sid@example.org".into());
    expect_err(auth.login(&signup).await, ErrorCode::BadRequest)?;
    signup.display_name = Some("Sid the Kid".into());
    auth.login(&signup).await?;
    let taken = expect_err(
        auth.login(&request("SID", LoginMode::Register)).await,
        ErrorCode::Conflict,
    )?;
    ensure(
        taken.field.as_deref() == Some("identity"),
        "a taken username names the identity field",
    )?;
    let mut signin = signup;
    signin.mode = Some(LoginMode::SignIn);
    signin.identity = "SiD".into();
    signin.display_name = Some("Do not overwrite".into());
    let LoginResponse::Ok(tokens) = auth.login(&signin).await? else {
        bail!("unexpected 2FA")
    };
    let (_, ready, _) = auth.connect(&tokens.token).await?;
    ensure(
        ready.me.identity == "sid"
            && ready
                .members
                .iter()
                .any(|m| m.id == ready.me.id && m.name == "Sid the Kid"),
        "sign-in overwrote the original profile",
    )?;

    let first = request("Zoë", LoginMode::Register);
    let second = request("ZOË", LoginMode::Register);
    let loser = match tokio::join!(auth.login(&first), auth.login(&second)) {
        (Ok(LoginResponse::Ok(_)), other) | (other, Ok(LoginResponse::Ok(_))) => other,
        _ => bail!("neither concurrent registration succeeded"),
    };
    expect_err(loser, ErrorCode::Conflict)?;
    Ok(())
}

pub async fn refresh_rotation(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let password = test_password();
    let first = login(&auth, "rex", &password).await?;

    // The response to this refresh is lost, so the client retries with
    // `first` inside the 10 s grace window and gets a working pair.
    let lost = auth.refresh(&first.refresh_token).await?;
    let retried = auth.refresh(&first.refresh_token).await?;
    ensure(
        retried.refresh_token != lost.refresh_token,
        "the retry issues a new refresh token",
    )?;
    expect_err(
        auth.refresh(&lost.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    auth.connect(&retried.token).await?;
    let second = auth.refresh(&retried.refresh_token).await?;
    let third = auth.refresh(&second.refresh_token).await?;

    // Once the replacement has been used, a retry is refused but harms nothing.
    expect_err(
        auth.refresh(&retried.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    let fourth = auth.refresh(&third.refresh_token).await?;
    auth.connect(&fourth.token).await?;

    // Replaying a token rotated more than 10 s ago revokes its whole family,
    // walking through the superseded `lost` token to the live tip.
    tokio::time::sleep(Duration::from_secs(11)).await;
    expect_err(
        auth.refresh(&first.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    expect_err(
        auth.refresh(&fourth.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;

    let fresh = login(&auth, "rex", &password).await?;
    auth.logout(&fresh.refresh_token).await?;
    expect_err(
        auth.refresh(&fresh.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    Ok(())
}

/// Posts a wrong password and returns the status: 401 while the
/// caller's budget lasts (each attempt spends one), then 429.
async fn login_status(base: &str, forwarded_for: &str) -> Result<u16> {
    let response = reqwest::Client::new()
        .post(format!("{base}/login"))
        .header("x-forwarded-for", forwarded_for)
        .json(&login_request(
            "proxy-owner",
            &format!("rc-canary-{}", test_password()),
        ))
        .send()
        .await?;
    Ok(response.status().as_u16())
}

/// Starts its own server on `[::]` that trusts only 127.0.0.1 as a reverse
/// proxy and allows three login attempts a minute per client. Requests over
/// 127.0.0.1 stand for a proxy and over ::1 for a client reaching the port
/// directly.
pub async fn trusted_proxy_rate_limits(env: &Env) -> Result<()> {
    let data_dir = env.work_dir.join("trusted-proxy");
    let log = env.work_dir.join("trusted-proxy.log");
    std::fs::create_dir_all(&data_dir)?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let _server = start_server(
        &env.server_bin,
        &data_dir,
        port,
        &log,
        &[
            ("RIPCORD_HOST", "::"),
            ("RIPCORD_TRUSTED_PROXIES", "127.0.0.1"),
            ("RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE", "3"),
        ],
    )
    .await?;
    let proxy = format!("http://127.0.0.1:{port}");
    let direct = format!("http://[::1]:{port}");
    let expect = |got: u16, want: u16, what: &str| {
        ensure(got == want, format!("{what}: expected {want}, got {got}"))
    };

    // Establish a real member before exhausting a different client's budget.
    let auth = Auth::new(&proxy);
    ripcord_e2e::setup::local(&auth, &data_dir, "proxy-owner", &test_password()).await?;
    let neighbour_password = test_password();
    login(&auth, "neighbour", &neighbour_password).await?;

    // Through the proxy, each forwarded client has its own budget.
    for _ in 0..3 {
        expect(login_status(&proxy, "203.0.113.1").await?, 401, "client A")?;
    }
    expect(
        login_status(&proxy, "203.0.113.1").await?,
        429,
        "client A past its budget",
    )?;
    // A fake address the client put in front of the one the proxy saw
    // does not buy a fresh budget.
    expect(
        login_status(&proxy, "198.51.100.9, 203.0.113.1").await?,
        429,
        "client A with a spoofed first hop",
    )?;
    let mut sign_in = login_request("neighbour", &neighbour_password);
    sign_in.mode = Some(LoginMode::SignIn);
    let response = reqwest::Client::new()
        .post(format!("{proxy}/login"))
        .header("x-forwarded-for", "203.0.113.2")
        .json(&sign_in)
        .send()
        .await?
        .error_for_status()?
        .json::<LoginResponse>()
        .await?;
    ensure(
        matches!(response, LoginResponse::Ok(_)),
        "client B can still sign in",
    )?;

    // From an untrusted peer the header is ignored: every attempt spends
    // the peer's own budget, whatever address it claims.
    for i in 0..3 {
        let spoofed = format!("203.0.113.{}", 10 + i);
        expect(login_status(&direct, &spoofed).await?, 401, "direct client")?;
    }
    expect(
        login_status(&direct, "203.0.113.20").await?,
        429,
        "direct client claiming a fresh address",
    )?;
    Ok(())
}

/// The scripts also check the complete output after the run, including
/// setup, recovery, other servers and the supervised LiveKit process.
pub async fn private_diagnostics(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (owner, _, _) = auth.connect(&env.owner.token).await?;
    // Authenticated legacy names can contain free text. They get an
    // omission marker, not the text or a substitute identifier.
    let canary = || format!("rc-canary-{}", test_password());
    let legacy = login(&auth, "rc-canary@example.org", &canary()).await?;
    drop(auth.connect(&legacy.token).await?);
    let mut tokens = login(&auth, "iris", &canary()).await?;
    let client = Client::connect(auth.clone(), &mut tokens).await?;
    let mut wrong = login_request("rc-canary-member", &canary());
    wrong.mode = Some(LoginMode::SignIn);
    wrong.invite = Some("rc-canary-invite".into());
    expect_err(auth.login(&wrong).await, ErrorCode::NotFound)?;
    expect_err(
        auth.verify_2fa(&Verify2faRequest {
            challenge_token: "rc-canary-challenge".into(),
            code: "rc-canary-recovery".into(),
            is_recovery_code: true,
        })
        .await,
        ErrorCode::Unauthorized,
    )?;
    let temp = client
        .upload("rc-canary-file.txt", b"rc-canary-bytes".to_vec())
        .await?;
    let channel_id = client.state().visible_channels()[0].id;
    client
        .request::<SendMessage>(SendMessageParams {
            channel_id,
            content: "rc-canary-message".into(),
            files: vec![temp.id],
        })
        .await?;
    let missing = reqwest::get(format!(
        "{}/public/rc-canary-missing.txt?accessToken=rc-canary-url",
        env.url
    ))
    .await?;
    ensure(
        missing.status().is_client_error(),
        "missing attachment rejected",
    )?;
    diagnostic_faults(env, &owner, &client, channel_id).await?;
    owner
        .request::<KickUser>(ModerateUserParams {
            user_id: client.state().me.id,
            reason: Some("rc-canary-reason".into()),
        })
        .await?;
    wait_until(
        &client,
        "private reason received",
        |_, status| matches!(status, Status::Stopped(info) if info.reason == "rc-canary-reason"),
    )
    .await?;
    let logs = std::fs::read_to_string(env.work_dir.join("client.log"))?;
    ensure(
        logs.contains("connection ended") && logs.contains(&close::KICKED.to_string()),
        "client logged the close code",
    )?;
    ensure(
        !logs.contains("rc-canary")
            && !logs.contains(&tokens.token)
            && !logs.contains(&tokens.refresh_token),
        "private data in client diagnostics",
    )
}

async fn diagnostic_faults(
    env: &Env,
    owner: &ripcord_client::Connection,
    client: &Client,
    text: i64,
) -> Result<()> {
    use livekit::prelude::TrackSource;
    use ripcord_client::diagnostics::{Reason, Stage};
    use ripcord_e2e::peer::{Media, Peer};
    let voice = client
        .state()
        .visible_channels()
        .into_iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .id;
    std::fs::write(
        env.work_dir.join("diagnostic-channels.json"),
        serde_json::to_vec(&[text, voice])?,
    )?;
    let join = || VoiceJoinParams {
        channel_id: voice,
        ..Default::default()
    };
    for private in [true, false] {
        for channel_id in [text, voice] {
            owner
                .request::<UpdateChannel>(UpdateChannelParams {
                    channel_id,
                    private: Some(private),
                    ..Default::default()
                })
                .await?;
        }
        if private {
            expect_err(
                client
                    .request::<SendMessage>(SendMessageParams {
                        channel_id: text,
                        content: "rc-canary-denied".into(),
                        files: vec![],
                    })
                    .await,
                ErrorCode::Forbidden,
            )?;
            expect_err(
                client.request::<VoiceJoin>(join()).await,
                ErrorCode::Forbidden,
            )?;
        }
    }

    // Real API admission and decoded LiveKit audio. Only the stalled first
    // connection and the result of the output sink are injected here.
    let (sender, _) = Peer::join(
        owner,
        &env.url,
        voice,
        Media {
            mic: Some(440.0),
            ..Default::default()
        },
    )
    .await?;
    for recover in [false, true] {
        let action = client.action("voice.join", Some(voice));
        let joined = client.request_with::<VoiceJoin>(join(), &action).await?;
        if recover {
            let stalled =
                tokio::time::timeout(Duration::from_millis(500), std::future::pending::<()>())
                    .await;
            ensure(stalled.is_err(), "first media attempt timed out")?;
            action.stage(Stage::MediaConnect, Reason::Timeout);
            action.retry();
        }
        let receiver = Peer::connect(&env.url, &joined, Media::default()).await?;
        action.stage(Stage::MediaConnect, Reason::Ok);
        let audio = TrackSource::Microphone;
        let wait = Duration::from_secs(10);
        receiver
            .wait_received(sender.user_id, audio, wait, "subscription", |r| r.live)
            .await?;
        action.stage(Stage::Subscribe, Reason::Ok);
        receiver
            .wait_received(sender.user_id, audio, wait, "decoded tone", |r| r.loud > 0)
            .await?;
        action.stage(Stage::FirstAudio, Reason::Ok);
        action.stage(
            Stage::Playback,
            if recover {
                Reason::Ok
            } else {
                Reason::OutputUnavailable
            },
        );
        if recover {
            // Drain both fault traces before deliberately exhausting this account's permits.
            tokio::time::sleep(Duration::from_secs(1)).await;
            let before = receiver.received(sender.user_id, audio).loud;
            reject_batches(env, &client.tokens().token).await?;
            client
                .request::<SendMessage>(SendMessageParams {
                    channel_id: text,
                    content: "rc-canary-under-load".into(),
                    files: vec![],
                })
                .await?;
            receiver
                .wait_received(sender.user_id, audio, wait, "audio under load", |r| {
                    r.loud > before + 20
                })
                .await?;
        }
        client.request::<VoiceLeave>(Empty {}).await?;
        receiver.close().await;
    }
    owner.request::<VoiceLeave>(Empty {}).await?;
    sender.close().await;
    Ok(())
}

async fn reject_batches(env: &Env, token: &str) -> Result<()> {
    use ripcord_protocol::diagnostics::{MAX_BYTES, Reason, Stage, Trace};
    use serde_json::json;
    let url = format!("{}/ws", env.url.replacen("http://", "ws://", 1));
    let mut batch = json!({"t":"diagnostics", "events":[Trace::new("voice.output", None, None).record(Stage::Apply, Reason::Ok, 0)]});
    let (mut guest, _) = tokio_tungstenite::connect_async(url.as_str()).await?;
    guest.send(Message::text(batch.to_string())).await?;
    ensure(
        matches!(guest.next().await, Some(Ok(Message::Close(Some(frame)))) if u16::from(frame.code) == close::UNAUTHORIZED),
        "guest batch rejected",
    )?;

    let (mut socket, _) = tokio_tungstenite::connect_async(url.as_str()).await?;
    socket
        .send(Message::text(
            json!({"t":"auth", "token": token}).to_string(),
        ))
        .await?;
    ensure(
        matches!(socket.next().await, Some(Ok(Message::Text(_)))),
        "authenticated",
    )?;
    batch["events"][0]["username"] = json!("rc-canary-forged");
    socket.send(Message::text(batch.to_string())).await?;
    socket
        .send(Message::text(format!("{batch}{}", " ".repeat(MAX_BYTES))))
        .await?;
    for _ in 0..45 {
        socket.send(Message::text(batch.to_string())).await?;
    }
    socket.send(Message::text(r#"{"t":"ping"}"#)).await?;
    while let Some(Ok(Message::Text(text))) = socket.next().await {
        if serde_json::from_str::<serde_json::Value>(&text)?["t"] == "pong" {
            // Drop the TCP stream without sending a WebSocket close frame.
            drop(socket);
            return Ok(());
        }
    }
    bail!("diagnostic flood interrupted signalling")
}

pub async fn two_factor(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let password = test_password();
    let (old_tokens, frank, ready, _frank_events) = connect(&auth, "frank", &password).await?;
    let (_other, _, mut other_events) = auth.connect(&old_tokens.token).await?;

    let wrong = PasswordParams {
        password: "wrong-password".into(),
    };
    expect_err(
        frank.request::<TotpSetup>(wrong).await,
        ErrorCode::BadRequest,
    )?;
    let setup = frank
        .request::<TotpSetup>(PasswordParams {
            password: password.clone(),
        })
        .await?;
    ensure(
        setup.uri.starts_with("otpauth://totp/") && setup.recovery_codes.len() == 8,
        "setup output",
    )?;
    let confirm = |code: String| TotpConfirmParams {
        setup_token: setup.setup_token.clone(),
        code,
    };
    expect_err(
        frank
            .request::<TotpConfirm>(confirm(totp_code(&setup.secret, 5)?))
            .await,
        ErrorCode::BadRequest,
    )?;
    let voice = VoiceJoinParams {
        channel_id: ready
            .channels
            .iter()
            .find(|c| c.kind == ChannelKind::Voice)
            .ok_or_else(|| anyhow!("missing voice channel"))?
            .id,
        ..Default::default()
    };
    frank.request::<VoiceJoin>(voice).await?;
    let mut used_codes = Vec::new();
    let renewed = frank
        .request::<TotpConfirm>(confirm(
            fresh_totp_code(&setup.secret, &mut used_codes).await?,
        ))
        .await?;
    // The connection that enabled 2FA keeps its existing call.
    frank.request::<VoiceLeave>(Empty {}).await?;

    let kicked = wait_closed(&mut other_events).await?;
    ensure(
        kicked.code == close::KICKED,
        format!("the other connection closed with {kicked:?}"),
    )?;
    let status = frank.request::<TotpStatus>(Empty {}).await?;
    ensure(status.enabled, "the enrolling connection stays usable")?;
    expect_err(
        auth.refresh(&old_tokens.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    auth.connect(&renewed.token).await?;

    let challenge = || async {
        match auth.login(&login_request("FrAnK", &password)).await? {
            LoginResponse::TwoFactorRequired { challenge_token } => Ok(challenge_token),
            other => bail!("expected a 2FA challenge, got {other:?}"),
        }
    };
    let verify = |challenge_token: String, code: String, is_recovery_code: bool| {
        let auth = auth.clone();
        async move {
            auth.verify_2fa(&Verify2faRequest {
                challenge_token,
                code,
                is_recovery_code,
            })
            .await
        }
    };
    expect_err(
        verify(challenge().await?, totp_code(&setup.secret, 5)?, false).await,
        ErrorCode::Unauthorized,
    )?;
    let code = fresh_totp_code(&setup.secret, &mut used_codes).await?;
    verify(challenge().await?, code, false).await?;

    let recovery = setup.recovery_codes[0].clone();
    verify(challenge().await?, recovery.clone(), true).await?;
    expect_err(
        verify(challenge().await?, recovery, true).await,
        ErrorCode::Unauthorized,
    )?;
    let tokens = verify(
        challenge().await?,
        setup.recovery_codes[1].to_uppercase(),
        true,
    )
    .await?;
    let (watcher, _, mut watcher_events) = auth.connect(&tokens.token).await?;

    // Regenerating replaces every unused recovery code.
    let password_and_code = |code: String| PasswordAndCodeParams {
        password: password.clone(),
        code,
    };
    let regenerated = frank
        .request::<TotpRegenerateRecoveryCodes>(password_and_code(
            fresh_totp_code(&setup.secret, &mut used_codes).await?,
        ))
        .await?;
    ensure(
        regenerated.recovery_codes.len() == 8
            && !regenerated
                .recovery_codes
                .iter()
                .any(|c| setup.recovery_codes.contains(c)),
        "eight new recovery codes",
    )?;
    expect_err(
        verify(challenge().await?, setup.recovery_codes[2].clone(), true).await,
        ErrorCode::Unauthorized,
    )?;
    verify(
        challenge().await?,
        regenerated.recovery_codes[0].clone(),
        true,
    )
    .await?;

    // Disabling renews the caller's tokens and closes the other sessions.
    expect_err(
        frank
            .request::<TotpDisable>(PasswordAndCodeParams {
                password: "wrong-password".into(),
                code: totp_code(&setup.secret, 0)?,
            })
            .await,
        ErrorCode::BadRequest,
    )?;
    let other_call = watcher.request::<VoiceJoin>(voice).await?;
    let disabled = frank
        .request::<TotpDisable>(password_and_code(
            fresh_totp_code(&setup.secret, &mut used_codes).await?,
        ))
        .await?;
    let kicked = wait_closed(&mut watcher_events).await?;
    ensure(
        kicked.code == close::KICKED,
        format!("disabling 2FA closed the other session with {kicked:?}"),
    )?;
    let response = reqwest::Client::new()
        .get(format!("{}/rtc/validate", env.url))
        .bearer_auth(other_call.token)
        .send()
        .await?;
    ensure(
        response.status() == 401,
        "disabling 2FA revoked the other device's call grant",
    )?;
    let status = frank.request::<TotpStatus>(Empty {}).await?;
    ensure(!status.enabled, "2FA is off")?;
    login(&auth, "frank", &password).await?;
    auth.connect(&disabled.token).await?;
    Ok(())
}

/// Runs against a server whose idle timeout is shortened for the suite.
pub async fn idle_timeout(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.idle_url);
    let owner =
        ripcord_e2e::setup::owner(&auth, &crate::owner_code("idle")?, OWNER, &test_password())
            .await?;
    ripcord_e2e::setup::open(&auth, &owner).await?;
    let tokens = login(&auth, "sid", &test_password()).await?;
    let (sender, _, _) = auth.connect(&owner.token).await?;
    let ws_url = format!("{}/ws", env.idle_url.replacen("http://", "ws://", 1));
    let auth_frame = serde_json::json!({"t": "auth", "token": tokens.token}).to_string();

    // Two raw sockets: one never sends after auth, one pings every second.
    let (mut silent, _) = tokio_tungstenite::connect_async(ws_url.as_str()).await?;
    silent.send(Message::text(auth_frame.clone())).await?;
    let (mut pinging, _) = tokio_tungstenite::connect_async(ws_url.as_str()).await?;
    pinging.send(Message::text(auth_frame)).await?;
    let start = Instant::now();

    // Keep events flowing without making the three-second window depend on password hashing.
    let feeder = tokio::spawn(async move {
        for status in [PresenceStatus::Away, PresenceStatus::Online]
            .into_iter()
            .cycle()
        {
            if sender
                .request::<SetStatus>(SetStatusParams { status, auto: true })
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let pinger = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if pinging
                .send(Message::text(r#"{"t":"ping"}"#))
                .await
                .is_err()
            {
                return false;
            }
            // Drain what arrived; a close means the pinging socket was dropped.
            while let Ok(Some(message)) =
                tokio::time::timeout(Duration::from_millis(10), pinging.next()).await
            {
                if !matches!(message, Ok(Message::Text(_))) {
                    return false;
                }
            }
        }
    });

    let deadline = tokio::time::Instant::now() + env.idle_timeout + Duration::from_secs(10);
    let mut events = 0;
    let outcome = loop {
        match tokio::time::timeout_at(deadline, silent.next()).await {
            Err(_) => {
                break Err(anyhow!(
                    "the silent socket was still open after the deadline"
                ));
            }
            Ok(Some(Ok(Message::Text(text)))) => {
                if text.as_str().contains(r#""e":"user.presence""#) {
                    events += 1;
                }
            }
            Ok(Some(Ok(Message::Close(frame)))) => break Ok(frame),
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => break Err(anyhow!("the silent socket failed: {error}")),
            Ok(None) => break Ok(None),
        }
    };
    let elapsed = start.elapsed();
    feeder.abort();
    // A wrongly closed pinging socket shows within its next ping.
    if outcome.is_ok() {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let pinging_alive = !pinger.is_finished();
    pinger.abort();
    let close = outcome?;

    ensure(
        events >= 5,
        format!("the silent client got only {events} events"),
    )?;
    ensure(
        elapsed >= env.idle_timeout - Duration::from_millis(500)
            && elapsed < env.idle_timeout + Duration::from_secs(3),
        format!(
            "closed after {elapsed:?}, expected about {:?}",
            env.idle_timeout
        ),
    )?;
    ensure(
        close.is_some_and(|f| u16::from(f.code) == close::SERVER_SHUTDOWN),
        "the idle socket got a close frame",
    )?;
    ensure(pinging_alive, "the pinging socket stayed open")?;
    Ok(())
}

pub async fn kick_and_ban(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (olive, ready, mut olive_events) = auth.connect(&env.owner.token).await?;
    let password = test_password();
    let (kim_tokens, _kim, kim_ready, mut kim_events) = connect(&auth, "kim", &password).await?;
    let kim_id = kim_ready.me.id;
    let target = |reason: Option<&str>| ModerateUserParams {
        user_id: kim_id,
        reason: reason.map(Into::into),
    };

    olive.request::<KickUser>(target(Some("cool off"))).await?;
    let kicked = wait_closed(&mut kim_events).await?;
    ensure(
        kicked.code == close::KICKED && kicked.reason == "cool off",
        format!("kick closed with {kicked:?}"),
    )?;

    let (kim, _, mut kim_events) = auth.connect(&kim_tokens.token).await?;
    let olive_id = ready.me.id;
    expect_err(
        kim.request::<KickUser>(ModerateUserParams {
            user_id: olive_id,
            reason: None,
        })
        .await,
        ErrorCode::Forbidden,
    )?;

    olive.request::<BanUser>(target(Some("spam"))).await?;
    let banned = wait_closed(&mut kim_events).await?;
    ensure(
        banned.code == close::BANNED && banned.reason == "spam",
        format!("ban closed with {banned:?}"),
    )?;
    wait_for(&mut olive_events, |e| match e {
        Event::UserUpdated(m) if m.id == kim_id && m.banned => Some(()),
        _ => None,
    })
    .await?;

    let refused = expect_err(
        auth.login(&login_request("kim", &password)).await,
        ErrorCode::Forbidden,
    )?;
    ensure(refused.message.contains("spam"), refused.message)?;
    match auth.connect(&kim_tokens.token).await {
        Err(Error::Closed(Some(info))) if info.code == close::BANNED => {}
        other => bail!(
            "a banned token should close with BANNED, got {:?}",
            other.map(|_| ())
        ),
    }
    expect_err(
        olive.request::<KickUser>(target(None)).await,
        ErrorCode::NotFound,
    )?;
    expect_err(
        olive
            .request::<BanUser>(ModerateUserParams {
                user_id: olive_id,
                reason: None,
            })
            .await,
        ErrorCode::BadRequest,
    )?;
    Ok(())
}

pub async fn v28_fixture(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.fixture_url);
    let users = &env.fixture["users"];
    let field =
        |index: usize, name: &str| users[index][name].as_str().unwrap_or_default().to_string();

    // alice: a plain v2.8 account.
    let (_, _, ready, _) = connect(&auth, &field(0, "identity"), &field(0, "password")).await?;
    let channels: Vec<&str> = ready.channels.iter().map(|c| c.name.as_str()).collect();
    ensure(
        channels.contains(&"fixture-chat") && !channels.contains(&"fixture-secret"),
        format!("alice sees the public v2.8 channels only: {channels:?}"),
    )?;
    let carol = ready.members.iter().find(|m| m.id == 4);
    ensure(
        ready.members.len() == 4 && carol.is_some_and(|c| c.banned),
        "v2.8 members, carol banned",
    )?;

    // bob: enrolled in 2FA by v2.8, with its encrypted secret and hashed codes.
    let bob_login = login_request(&field(1, "identity"), &field(1, "password"));
    let challenge = || async {
        match auth.login(&bob_login).await? {
            LoginResponse::TwoFactorRequired { challenge_token } => Ok(challenge_token),
            other => bail!("bob should need 2FA, got {other:?}"),
        }
    };
    auth.verify_2fa(&Verify2faRequest {
        challenge_token: challenge().await?,
        code: totp_code(&field(1, "totpSecret"), 0)?,
        is_recovery_code: false,
    })
    .await?;
    let recovery = users[1]["recoveryCodes"][0]
        .as_str()
        .unwrap_or_default()
        .to_string();
    auth.verify_2fa(&Verify2faRequest {
        challenge_token: challenge().await?,
        code: recovery,
        is_recovery_code: true,
    })
    .await?;

    // carol: banned by v2.8.
    let refused = expect_err(
        auth.login(&login_request(&field(2, "identity"), &field(2, "password")))
            .await,
        ErrorCode::Forbidden,
    )?;
    ensure(refused.message.contains("fixture ban"), refused.message)?;

    // The dev-seeded owner kept the default password, so the server rotated
    // it at start and requires a change.
    let seed = &env.fixture["seedOwner"];
    let identity = seed["identity"].as_str().context("seed owner identity")?;
    let default_password = seed["password"].as_str().context("seed owner password")?;
    expect_err(
        auth.login(&login_request(identity, default_password)).await,
        ErrorCode::Unauthorized,
    )?;
    let rescue_password = test_password();
    let rescue = ripcord_e2e::setup::owner(
        &auth,
        &crate::owner_code("fixture")?,
        "rescue",
        &rescue_password,
    )
    .await?;
    let (helper, _, _) = auth.connect(&rescue.token).await?;
    let temporary = test_password();
    helper
        .request::<ResetUserPassword>(ResetPasswordParams {
            target: OwnerResetParams {
                user_id: 1,
                owner_password: rescue_password,
                owner_code: String::new(),
            },
            new_password: temporary.clone(),
        })
        .await?;
    let (_, owner, ready, _) = connect(&auth, identity, &temporary).await?;
    ensure(
        ready.me.must_change_password && ready.members.is_empty(),
        "the rotated owner must change their password first",
    )?;
    expect_err(
        owner.request::<TotpStatus>(Empty {}).await,
        ErrorCode::Forbidden,
    )?;
    let tokens = owner
        .request::<ChangePassword>(ChangePasswordParams {
            current_password: temporary,
            new_password: test_password(),
        })
        .await?;
    let (_, ready, _) = auth.connect(&tokens.token).await?;
    let channels: Vec<&str> = ready.channels.iter().map(|c| c.name.as_str()).collect();
    ensure(
        !ready.me.must_change_password && channels.contains(&"fixture-secret"),
        format!("the owner sees the private v2.8 channel: {channels:?}"),
    )?;
    Ok(())
}
