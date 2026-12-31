use std::{
    collections::HashMap,
    path::Path,
    sync::{LazyLock, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use ripcord_client::{
    Auth, Client, CloseInfo, Connection, Error, Events, State, Status,
    protocol::{
        ErrorBody, ErrorCode, Event, Ready, Tokens,
        http::{LoginRequest, LoginResponse},
    },
};
use tokio::process::{Child, Command};

pub use ripcord_e2e::setup::test_password;

const WAIT: Duration = Duration::from_secs(5);
/// Long enough for a client's reconnect backoff to reach a restarted server.
const CLIENT_WAIT: Duration = Duration::from_secs(15);

/// Keep the same credential across devices and reconnects within one suite run.
pub fn password_for(identity: &str) -> String {
    static PASSWORDS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);
    PASSWORDS
        .lock()
        .unwrap()
        .entry(identity.into())
        .or_insert_with(test_password)
        .clone()
}

pub fn login_request(identity: &str, password: &str) -> LoginRequest {
    LoginRequest {
        identity: identity.into(),
        password: password.into(),
        ..Default::default()
    }
}

/// Logs in a user without 2FA, registering them if needed.
pub async fn login(auth: &Auth, identity: &str, password: &str) -> Result<Tokens> {
    match auth.login(&login_request(identity, password)).await? {
        LoginResponse::Ok(tokens) => Ok(tokens),
        other => bail!("{identity}: expected tokens, got {other:?}"),
    }
}

/// Logs in and connects.
pub async fn connect(
    auth: &Auth,
    identity: &str,
    password: &str,
) -> Result<(Tokens, Connection, Ready, Events)> {
    let tokens = login(auth, identity, password).await?;
    let (conn, ready, events) = auth.connect(&tokens.token).await?;
    Ok((tokens, conn, ready, events))
}

/// Checks that a call failed with `code` and returns the server's error.
pub fn expect_err<T: std::fmt::Debug>(
    result: Result<T, Error>,
    code: ErrorCode,
) -> Result<ErrorBody> {
    match result {
        Err(Error::Api(body)) if body.code == code => Ok(body),
        other => bail!("expected a {code:?} error, got {other:?}"),
    }
}

/// Waits for an event that `pick` accepts, skipping others.
pub async fn wait_for<T>(
    events: &mut Events,
    mut pick: impl FnMut(&Event) -> Option<T>,
) -> Result<T> {
    tokio::time::timeout(WAIT, async {
        while let Some(frame) = events.next().await {
            if let Some(found) = pick(&frame.event) {
                return Ok(found);
            }
        }
        bail!("connection ended first: {:?}", events.ended())
    })
    .await
    .map_err(|_| anyhow!("no matching event within {WAIT:?}"))?
}

/// Collects events until `done` accepts one, and returns the events before
/// it.
pub async fn collect_until(
    events: &mut Events,
    mut done: impl FnMut(&Event) -> bool,
) -> Result<Vec<Event>> {
    tokio::time::timeout(WAIT, async {
        let mut before = Vec::new();
        while let Some(frame) = events.next().await {
            if done(&frame.event) {
                return Ok(before);
            }
            before.push(frame.event);
        }
        bail!("connection ended first: {:?}", events.ended())
    })
    .await
    .map_err(|_| anyhow!("no matching event within {WAIT:?}"))?
}

/// Waits for the server to close the connection and returns its close frame.
pub async fn wait_closed(events: &mut Events) -> Result<CloseInfo> {
    tokio::time::timeout(WAIT, async { while events.next().await.is_some() {} })
        .await
        .map_err(|_| anyhow!("connection still open after {WAIT:?}"))?;
    match events.ended() {
        Some(Error::Closed(Some(info))) => Ok(info),
        other => bail!("expected a close frame, got {other:?}"),
    }
}

/// Waits until `check` accepts the client's state and status.
pub async fn wait_until(
    client: &Client,
    what: &str,
    mut check: impl FnMut(&State, &Status) -> bool,
) -> Result<()> {
    let mut changes = client.subscribe();
    tokio::time::timeout(CLIENT_WAIT, async {
        loop {
            if check(&client.state(), &client.status()) {
                return Ok(());
            }
            changes.changed().await?;
        }
    })
    .await
    .map_err(|_| {
        anyhow!(
            "{what}: not within {CLIENT_WAIT:?}; status {:?}",
            client.status()
        )
    })?
}

/// Starts the server binary on `port` with `data_dir` and the extra
/// environment `env`, appending its log to `log`, and waits until it answers
/// on 127.0.0.1. The server dies with the handle.
pub async fn start_server(
    bin: &str,
    data_dir: &Path,
    port: u16,
    log: &Path,
    env: &[(&str, &str)],
) -> Result<Child> {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    let stdout = log.try_clone()?;
    let child = Command::new(bin)
        .env("RIPCORD_DATA_DIR", data_dir)
        .env("RIPCORD_HOST", "127.0.0.1")
        .env("RIPCORD_PORT", port.to_string())
        .env("RIPCORD_LOGIN_ATTEMPTS_PER_MINUTE", "1000")
        .env("RUST_LOG", "info")
        .envs(env.iter().copied())
        .stdout(stdout)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {bin}"))?;
    let auth = Auth::new(&format!("http://127.0.0.1:{port}"));
    for _ in 0..100 {
        if auth.info().await.is_ok() {
            return Ok(child);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("the server on port {port} did not answer")
}

/// Stops a server with SIGTERM, so it closes its sockets with
/// `SERVER_SHUTDOWN`, and waits for it to exit.
pub async fn stop_server(mut child: Child) -> Result<()> {
    let pid = child.id().context("the server already exited")?;
    let status = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    ensure(status.success(), "kill -TERM failed")?;
    tokio::time::timeout(WAIT, child.wait()).await??;
    Ok(())
}

fn unix_secs() -> Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64)
}

/// The TOTP code for `secret` at `offset_steps` 30 s steps from now.
pub fn totp_code(secret: &str, offset_steps: i64) -> Result<String> {
    let secret =
        totp_rs::Secret::try_from_base32(secret).map_err(|e| anyhow!("bad secret: {e:?}"))?;
    let totp = totp_rs::Builder::new()
        .with_secret(secret)
        .build()
        .map_err(|e| anyhow!("building TOTP: {e:?}"))?;
    let now = unix_secs()?;
    Ok(totp.generate((now + offset_steps * 30) as u64).to_string())
}

pub fn ensure(condition: bool, message: impl Into<String>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(anyhow!(message.into()))
    }
}

/// A TOTP code the server accepts now that is not in `used`, and adds it
/// there. The server takes each code once, and only from the current step or
/// one either side, so when those are spent this waits for the next step.
pub async fn fresh_totp_code(secret: &str, used: &mut Vec<String>) -> Result<String> {
    loop {
        let into_step = unix_secs()? % 30;
        // The previous step's code lapses at the next boundary.
        let offsets: &[i64] = if into_step < 25 { &[0, 1, -1] } else { &[0, 1] };
        for &offset in offsets {
            let code = totp_code(secret, offset)?;
            if !used.contains(&code) {
                used.push(code.clone());
                return Ok(code);
            }
        }
        tokio::time::sleep(Duration::from_secs((31 - into_step) as u64)).await;
    }
}
