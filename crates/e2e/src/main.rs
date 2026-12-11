//! The end-to-end suite. `rust/scripts/e2e.sh` starts the real server twice,
//! on a fresh data dir and on a copy of the v2.8 fixture, and runs this
//! binary against both with these variables:
//!
//! - `RIPCORD_E2E_URL`: the fresh server.
//! - `RIPCORD_E2E_SECRET_TOKEN`: the ownership token it printed at first start.
//! - `RIPCORD_E2E_FIXTURE_URL`: the server on the v2.8 fixture.
//! - `RIPCORD_E2E_FIXTURE_OWNER_PASSWORD`: the password it printed when it
//!   rotated the fixture's seed owner.
//! - `RIPCORD_E2E_FIXTURE`: the fixture's `fixture.json`.
//!
//! Each scenario uses its own accounts. Exits non-zero if any scenario fails.

mod scenarios;
mod support;

use std::{future::Future, time::Instant};

use anyhow::{Context, Result};

pub struct Env {
    pub url: String,
    pub secret_token: String,
    pub fixture_url: String,
    pub fixture_owner_password: String,
    pub fixture: serde_json::Value,
}

fn var(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set; run rust/scripts/e2e.sh"))
}

async fn run(name: &str, failures: &mut Vec<String>, scenario: impl Future<Output = Result<()>>) {
    let start = Instant::now();
    let result = tokio::time::timeout(std::time::Duration::from_secs(90), scenario)
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("timed out")));
    let secs = start.elapsed().as_secs_f32();
    match result {
        Ok(()) => println!("PASS  {name} ({secs:.1}s)"),
        Err(error) => {
            println!("FAIL  {name} ({secs:.1}s): {error:#}");
            failures.push(name.to_string());
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let fixture_path = var("RIPCORD_E2E_FIXTURE")?;
    let env = Env {
        url: var("RIPCORD_E2E_URL")?,
        secret_token: var("RIPCORD_E2E_SECRET_TOKEN")?,
        fixture_url: var("RIPCORD_E2E_FIXTURE_URL")?,
        fixture_owner_password: var("RIPCORD_E2E_FIXTURE_OWNER_PASSWORD")?,
        fixture: serde_json::from_str(&std::fs::read_to_string(&fixture_path)?)
            .with_context(|| format!("reading {fixture_path}"))?,
    };

    let mut failures = Vec::new();
    let f = &mut failures;
    run(
        "register and log in",
        f,
        scenarios::register_and_login(&env),
    )
    .await;
    run(
        "websocket auth and ready",
        f,
        scenarios::websocket_ready(&env),
    )
    .await;
    run(
        "owner claim with the secret token",
        f,
        scenarios::owner_claim(&env),
    )
    .await;
    run(
        "join password and invites",
        f,
        scenarios::join_password_and_invites(&env),
    )
    .await;
    run(
        "refresh rotation and reuse detection",
        f,
        scenarios::refresh_rotation(&env),
    )
    .await;
    run(
        "2FA enrolment, code and recovery code login",
        f,
        scenarios::two_factor(&env),
    )
    .await;
    run("kick and ban close codes", f, scenarios::kick_and_ban(&env)).await;
    run("v2.8 database adoption", f, scenarios::v28_fixture(&env)).await;

    if failures.is_empty() {
        println!("all scenarios passed");
        Ok(())
    } else {
        anyhow::bail!(
            "{} scenario(s) failed: {}",
            failures.len(),
            failures.join(", ")
        )
    }
}
