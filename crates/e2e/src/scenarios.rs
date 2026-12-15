use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

use anyhow::{Result, anyhow, bail};
use ripcord_client::{
    Auth, Error,
    protocol::{
        Empty, ErrorCode, Event, Method, PresenceStatus, close,
        http::{LoginMode, LoginResponse, Verify2faRequest},
        methods::*,
    },
};

use crate::{
    Env,
    support::{
        connect, ensure, expect_err, fresh_totp_code, login, login_request, start_server,
        totp_code, wait_closed, wait_for,
    },
};

pub const OWNER: &str = "olive";
pub const OWNER_PASSWORD: &str = "olive-password";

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

    login(&auth, "ann", "ann-password").await?;
    login(&auth, "ann", "ann-password").await?;
    let wrong = expect_err(
        auth.login(&login_request("ann", "not-her-password")).await,
        ErrorCode::Unauthorized,
    )?;
    ensure(
        wrong.field.as_deref() == Some("password"),
        "wrong password names the password field",
    )?;
    expect_err(
        auth.login(&login_request("ann", "abc")).await,
        ErrorCode::BadRequest,
    )?;
    Ok(())
}

pub async fn websocket_ready(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, bea, ready, mut bea_events) = connect(&auth, "bea", "bea-password").await?;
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
    let cid_tokens = login(&auth, "cid", "cid-password").await?;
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

pub async fn owner_claim(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, observer, _, mut observer_events) = connect(&auth, "obi", "obi-password").await?;
    let (tokens, olive, ready, _olive_events) = connect(&auth, OWNER, OWNER_PASSWORD).await?;
    let olive_id = ready.me.id;

    let claim = |token: &str| ClaimOwnershipParams {
        token: token.into(),
    };
    expect_err(
        olive.request::<ClaimOwnership>(claim("wrong-token")).await,
        ErrorCode::Forbidden,
    )?;
    olive
        .request::<ClaimOwnership>(claim(&env.secret_token))
        .await?;
    wait_for(&mut observer_events, |e| match e {
        Event::UserUpdated(m) if m.id == olive_id && m.role_ids.contains(&1) => Some(()),
        _ => None,
    })
    .await?;
    expect_err(
        olive
            .request::<ClaimOwnership>(claim(&env.secret_token))
            .await,
        ErrorCode::Conflict,
    )?;

    let (_, ready, _) = auth.connect(&tokens.token).await?;
    let me = ready.members.iter().find(|m| m.id == olive_id);
    ensure(
        me.is_some_and(|m| m.role_ids.contains(&1)),
        "olive is an Owner after reconnecting",
    )?;
    expect_err(
        observer.request::<ClaimOwnership>(claim("guess")).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        observer
            .request::<UpdateServerSettings>(UpdateServerSettingsParams::default())
            .await,
        ErrorCode::Forbidden,
    )?;
    Ok(())
}

pub async fn join_password_and_invites(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, olive, _, mut olive_events) = connect(&auth, OWNER, OWNER_PASSWORD).await?;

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
        let mut request = login_request(identity, &format!("{identity}-password"));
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
        let mut request = login_request(identity, &format!("{identity}-password"));
        request.invite = Some(invite.into());
        request
    };
    let closed = expect_err(
        auth.login(&login_request("ivy", "ivy-password")).await,
        ErrorCode::Forbidden,
    )?;
    ensure(
        closed.field.as_deref() == Some("invite"),
        "closed registration names the invite field",
    )?;
    let invite = olive
        .request::<CreateInvite>(CreateInviteParams {
            code: Some("e2e-once".into()),
            max_uses: Some(1),
            ..Default::default()
        })
        .await?;
    ensure(
        invite.code == "e2e-once" && invite.max_uses == Some(1),
        format!("invite: {invite:?}"),
    )?;
    let mut register = login_request("ivy", "ivy-password");
    register.mode = Some(LoginMode::Register);
    let closed = expect_err(auth.login(&register).await, ErrorCode::Forbidden)?;
    ensure(
        closed.field.as_deref() == Some("invite"),
        "Create account on a closed server names the invite field",
    )?;
    // Sign in with an invite neither registers nor spends it.
    let mut sign_in = with_invite("ivy", "e2e-once");
    sign_in.mode = Some(LoginMode::SignIn);
    expect_err(auth.login(&sign_in).await, ErrorCode::NotFound)?;
    auth.login(&with_invite("ivy", "e2e-once")).await?;
    let used_up = expect_err(
        auth.login(&with_invite("ike", "e2e-once")).await,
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
    login(&auth, "jo", "jo-password").await?;

    expect_err(
        olive
            .request::<CreateInvite>(CreateInviteParams {
                code: Some("e2e-once".into()),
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
        let mut request = login_request(identity, &format!("{identity}-password"));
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
    auth.login(&request("sid", LoginMode::Register)).await?;
    let taken = expect_err(
        auth.login(&request("sid", LoginMode::Register)).await,
        ErrorCode::Conflict,
    )?;
    ensure(
        taken.field.as_deref() == Some("identity"),
        "a taken username names the identity field",
    )?;
    auth.login(&request("sid", LoginMode::SignIn)).await?;
    Ok(())
}

pub async fn refresh_rotation(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let first = login(&auth, "rex", "rex-password").await?;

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

    let fresh = login(&auth, "rex", "rex-password").await?;
    auth.logout(&fresh.refresh_token).await?;
    expect_err(
        auth.refresh(&fresh.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    Ok(())
}

/// Posts a login that fails validation and returns the status: 400 while the
/// caller's budget lasts (each attempt spends one), then 429.
async fn login_status(base: &str, forwarded_for: &str) -> Result<u16> {
    let response = reqwest::Client::new()
        .post(format!("{base}/login"))
        .header("content-type", "application/json")
        .header("x-forwarded-for", forwarded_for)
        .body(r#"{"identity":"","password":"xxxx"}"#)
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

    // Through the proxy, each forwarded client has its own budget.
    for _ in 0..3 {
        expect(login_status(&proxy, "203.0.113.1").await?, 400, "client A")?;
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
    expect(login_status(&proxy, "203.0.113.2").await?, 400, "client B")?;

    // From an untrusted peer the header is ignored: every attempt spends
    // the peer's own budget, whatever address it claims.
    for i in 0..3 {
        let spoofed = format!("203.0.113.{}", 10 + i);
        expect(login_status(&direct, &spoofed).await?, 400, "direct client")?;
    }
    expect(
        login_status(&direct, "203.0.113.20").await?,
        429,
        "direct client claiming a fresh address",
    )?;
    Ok(())
}

pub async fn two_factor(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (old_tokens, frank, _, _frank_events) = connect(&auth, "frank", "frank-password").await?;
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
            password: "frank-password".into(),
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
    let mut used_codes = Vec::new();
    let renewed = frank
        .request::<TotpConfirm>(confirm(
            fresh_totp_code(&setup.secret, &mut used_codes).await?,
        ))
        .await?;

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
        match auth
            .login(&login_request("frank", "frank-password"))
            .await?
        {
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
    let (_watcher, _, mut watcher_events) = auth.connect(&tokens.token).await?;

    // Regenerating replaces every unused recovery code.
    let password_and_code = |code: String| PasswordAndCodeParams {
        password: "frank-password".into(),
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
    let status = frank.request::<TotpStatus>(Empty {}).await?;
    ensure(!status.enabled, "2FA is off")?;
    login(&auth, "frank", "frank-password").await?;
    auth.connect(&disabled.token).await?;
    Ok(())
}

/// Runs against a server whose idle timeout is shortened for the suite.
pub async fn idle_timeout(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.idle_url);
    let tokens = login(&auth, "sid", "sid-password").await?;
    let ws_url = format!("{}/ws", env.idle_url.replacen("http://", "ws://", 1));
    let auth_frame = serde_json::json!({"t": "auth", "token": tokens.token}).to_string();

    // Two raw sockets: one never sends after auth, one pings every second.
    let (mut silent, _) = tokio_tungstenite::connect_async(ws_url.as_str()).await?;
    silent.send(Message::text(auth_frame.clone())).await?;
    let (mut pinging, _) = tokio_tungstenite::connect_async(ws_url.as_str()).await?;
    pinging.send(Message::text(auth_frame)).await?;
    let start = Instant::now();

    // Each registration is a user.created event for the silent client.
    let feeder = tokio::spawn({
        let auth = auth.clone();
        async move {
            // Aborted once the silent socket closes.
            for i in 0..1000 {
                let _ = login(&auth, &format!("feeder{i}"), "feeder-password").await;
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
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
                if text.as_str().contains(r#""t":"ev""#) {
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
    let (_, olive, _, mut olive_events) = connect(&auth, OWNER, OWNER_PASSWORD).await?;
    let (kim_tokens, _kim, kim_ready, mut kim_events) =
        connect(&auth, "kim", "kim-password").await?;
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
    let olive_id = auth
        .connect(&login(&auth, OWNER, OWNER_PASSWORD).await?.token)
        .await?
        .1
        .me
        .id;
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
        auth.login(&login_request("kim", "kim-password")).await,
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
    expect_err(
        auth.login(&login_request("ripcord", "ripcord")).await,
        ErrorCode::Unauthorized,
    )?;
    let (_, owner, ready, _) = connect(&auth, "ripcord", &env.fixture_owner_password).await?;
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
            current_password: env.fixture_owner_password.clone(),
            new_password: "ripcord-rust-password".into(),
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
