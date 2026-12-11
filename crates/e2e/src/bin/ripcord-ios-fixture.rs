//! Prepares a fresh server for the iOS UI tests, then proxies to it.
//!
//! `ripcord-ios-fixture <server-url> <secret-token> <control-dir>` registers
//! an Owner (claiming ownership with the server's secret token) and a second
//! member, adds a `Staff` category with a private channel, and prints the
//! credentials and the proxy's URL as `NAME=value` lines for
//! `rust/scripts/e2e-ios.sh` to pass to the tests. It then forwards
//! connections from the proxy URL to the server until killed. While
//! `<control-dir>/proxy-down` exists, it drops every proxied connection and
//! refuses new ones, so a test can cut the app off from the server while the
//! second member keeps a direct connection.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail};
use ripcord_client::{
    Auth,
    protocol::{
        ChannelKind,
        http::{LoginRequest, LoginResponse},
        methods::{
            ClaimOwnership, ClaimOwnershipParams, CreateCategory, CreateCategoryParams,
            CreateChannel, CreateChannelParams, UpdateChannel, UpdateChannelParams, UpdateProfile,
            UpdateProfileParams,
        },
    },
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    sync::watch,
};

const OWNER: (&str, &str, &str) = ("olive", "olive-fixture-password", "Olive");
const PEER: (&str, &str, &str) = ("sam", "sam-fixture-password", "Sam");

#[tokio::main]
async fn main() -> Result<()> {
    let [url, secret_token, control_dir] = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| {
            anyhow::anyhow!("usage: ripcord-ios-fixture <server-url> <secret-token> <control-dir>")
        })?;
    let auth = Auth::new(&url);

    let owner = connect(&auth, OWNER).await?;
    owner
        .request::<ClaimOwnership>(ClaimOwnershipParams {
            token: secret_token,
        })
        .await?;
    let category = owner
        .request::<CreateCategory>(CreateCategoryParams {
            name: "Staff".into(),
        })
        .await?;
    let channel = owner
        .request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Text,
            name: "moderators".into(),
            category_id: category.id,
        })
        .await?;
    owner
        .request::<UpdateChannel>(UpdateChannelParams {
            channel_id: channel.id,
            topic: Some("Owners and moderators only".into()),
            private: Some(true),
            ..Default::default()
        })
        .await?;
    drop(owner);
    connect(&auth, PEER).await?;

    let server = url
        .strip_prefix("http://")
        .context("the server URL must be http://")?
        .to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    println!("RIPCORD_OWNER_IDENTITY={}", OWNER.0);
    println!("RIPCORD_OWNER_PASSWORD={}", OWNER.1);
    println!("RIPCORD_PEER_IDENTITY={}", PEER.0);
    println!("RIPCORD_PEER_PASSWORD={}", PEER.1);
    println!("RIPCORD_PROXY_URL=http://{}", listener.local_addr()?);

    let flag = PathBuf::from(control_dir).join("proxy-down");
    let (down_tx, down) = watch::channel(false);
    tokio::spawn(async move {
        loop {
            let is_down = flag.exists();
            down_tx.send_if_modified(|down| std::mem::replace(down, is_down) != is_down);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    loop {
        let (mut inbound, _) = listener.accept().await?;
        if *down.borrow() {
            continue;
        }
        let (server, mut down) = (server.clone(), down.clone());
        tokio::spawn(async move {
            let Ok(mut outbound) = TcpStream::connect(&server).await else {
                return;
            };
            tokio::select! {
                _ = copy_bidirectional(&mut inbound, &mut outbound) => {}
                _ = down.wait_for(|down| *down) => {}
            }
        });
    }
}

/// Registers a member, names them, and returns their connection.
async fn connect(
    auth: &Auth,
    (identity, password, name): (&str, &str, &str),
) -> Result<ripcord_client::Connection> {
    let request = LoginRequest {
        identity: identity.into(),
        password: password.into(),
        ..Default::default()
    };
    let LoginResponse::Ok(tokens) = auth.login(&request).await? else {
        bail!("{identity} has 2FA");
    };
    let (connection, _, _) = auth.connect(&tokens.token).await?;
    connection
        .request::<UpdateProfile>(UpdateProfileParams {
            name: Some(name.into()),
            ..Default::default()
        })
        .await?;
    Ok(connection)
}
