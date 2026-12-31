//! One human Owner per disposable server. Open registration explicitly so
//! unrelated scenarios can create ordinary members without sharing invites.

use std::path::Path;

use anyhow::{Result, bail, ensure};
use ripcord_client::{
    Auth,
    protocol::{
        Tokens,
        http::{LoginMode, LoginRequest, LoginResponse},
        methods::{UpdateServerSettings, UpdateServerSettingsParams},
    },
};

pub fn test_password() -> String {
    format!("{:032x}", rand::random::<u128>())
}

pub fn code(data: &Path) -> Result<String> {
    let output = std::process::Command::new(std::env::var("RIPCORD_E2E_SERVER_BIN")?)
        .env("RIPCORD_DATA_DIR", data)
        .arg("owner-code")
        .output()?;
    ensure!(output.status.success(), "owner-code failed");
    ensure!(
        !String::from_utf8_lossy(&output.stderr).contains("rc-owner-"),
        "Owner code on stderr"
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub async fn local(auth: &Auth, data: &Path, identity: &str, password: &str) -> Result<Tokens> {
    let tokens = owner(auth, &code(data)?, identity, password).await?;
    open(auth, &tokens).await?;
    Ok(tokens)
}

pub async fn owner(auth: &Auth, code: &str, identity: &str, password: &str) -> Result<Tokens> {
    let LoginResponse::Ok(tokens) = auth
        .login(&LoginRequest {
            identity: identity.into(),
            password: password.into(),
            mode: Some(LoginMode::Register),
            invite: Some(code.into()),
            ..Default::default()
        })
        .await?
    else {
        bail!("unexpected 2FA during fixture setup");
    };
    Ok(tokens)
}

pub async fn open(auth: &Auth, tokens: &Tokens) -> Result<()> {
    let (owner, _, _) = auth.connect(&tokens.token).await?;
    owner
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            allow_new_users: Some(true),
            ..Default::default()
        })
        .await?;
    Ok(())
}
