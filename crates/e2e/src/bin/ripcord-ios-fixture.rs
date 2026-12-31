//! Prepares a fresh server for the iOS UI tests, then proxies to it.
//!
//! `ripcord-ios-fixture <server-url> <data-dir> <control-dir>` registers
//! an Owner with the operator command, a second
//! member, and a member named Tone for `ripcord-voice-peer` to sign in as. It adds a `Staff` category with a private `moderators` channel
//! and an `announcements` channel that members can read but not post in, and
//! a `history` text channel with 120 messages, so the history takes three
//! pages, and a `stage` voice channel where members may listen but not
//! speak. The Owner adds a `cat` custom emoji, and in a `gallery` text
//! channel the second member posts a message with an image, text and audio
//! attached, which others react to with 👍, 🎉, and `cat`. Tone is set away,
//! so the member list shows each presence. It prints the credentials and the proxy's URL as `NAME=value`
//! lines for
//! `scripts/e2e-ios.sh` to pass to the tests. It then forwards
//! connections from the proxy URL to the server until killed. While
//! `<control-dir>/proxy-down` exists, it drops every proxied connection and
//! refuses new ones, so a test can cut the app off from the server while the
//! second member keeps a direct connection. `rtc-down` cuts just LiveKit
//! signalling, leaving the app's seat and permission updates online.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail};
use ripcord_client::{
    Auth,
    protocol::{
        ChannelKind, ChannelPermission, PresenceStatus, Ready, Tokens,
        http::{LoginRequest, LoginResponse},
        methods::{
            ChannelOverrideSubject, CreateCategory, CreateCategoryParams, CreateChannel,
            CreateChannelParams, CreateEmoji, CreateEmojiParams, DeleteChannelOverride,
            MarkChannelRead, MarkReadParams, RemoveUserRole, SendMessage, SendMessageParams,
            SetChannelOverride, SetChannelOverrideParams, SetStatus, SetStatusParams,
            ToggleReaction, ToggleReactionParams, UpdateChannel, UpdateChannelParams,
            UpdateProfile, UpdateProfileParams, UpdateServerSettings, UpdateServerSettingsParams,
            UserRoleParams,
        },
    },
};
use ripcord_e2e::setup::test_password;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::watch,
};

const OWNER: (&str, &str) = ("olive", "Olive");
const PEER: (&str, &str) = ("sam", "Sam");
/// No roles or send permission. Blocking must still be reachable.
const VISITOR: (&str, &str) = ("visitor", "Alexandria Montgomery");
/// `ripcord-voice-peer` signs in as this member to sit in voice.
const VOICE_PEER: (&str, &str) = ("tone", "Tone");
/// Post the history between them, since a member may send 60 messages a
/// minute.
const POSTERS: [(&str, &str); 3] = [("ava", "Ava"), ("ben", "Ben"), ("cleo", "Cleo")];
const HISTORY_MESSAGES: usize = 120;
/// The custom emoji's image and the gallery's attachments.
const CAT_PNG: &[u8] = include_bytes!("../../../../spikes/desktop-chat/assets/emoji/cat.png");
const LOGO_PNG: &[u8] =
    include_bytes!("../../../../ios/Ripcord/Assets.xcassets/RipcordLogo.imageset/RipcordLogo.png");
const NOTES_TXT: &str = "Ripcord release notes\n\n- Reactions, attachments and typing on iOS\n";

/// A minute of silent 8 kHz mono PCM, longer than the player's read buffer.
fn recording() -> Vec<u8> {
    let size = 60u32 * 8000 * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend((size + 36).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes()); // PCM
    wav.extend(1u16.to_le_bytes()); // mono
    wav.extend(8000u32.to_le_bytes());
    wav.extend(16000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    wav.resize(44 + size as usize, 0);
    wav
}

#[tokio::main]
async fn main() -> Result<()> {
    let [url, data_dir, control_dir] = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| {
            anyhow::anyhow!("usage: ripcord-ios-fixture <server-url> <data-dir> <control-dir>")
        })?;
    let auth = Auth::new(&url);

    let owner_password = test_password();
    ripcord_e2e::setup::local(&auth, data_dir.as_ref(), OWNER.0, &owner_password).await?;
    let (owner, ready, owner_tokens) = connect(&auth, OWNER, &owner_password).await?;
    let category = owner
        .request::<CreateCategory>(CreateCategoryParams {
            name: "Staff".into(),
        })
        .await?;
    let create = |kind: ChannelKind, name: &str, category_id: i64, topic: &str, private: bool| {
        let owner = &owner;
        let (name, topic) = (name.to_string(), topic.to_string());
        async move {
            let channel = owner
                .request::<CreateChannel>(CreateChannelParams {
                    kind,
                    name,
                    category_id,
                })
                .await?;
            owner
                .request::<UpdateChannel>(UpdateChannelParams {
                    channel_id: channel.id,
                    topic: Some(topic),
                    private: Some(private),
                    ..Default::default()
                })
                .await?;
            anyhow::Ok(channel.id)
        }
    };
    create(
        ChannelKind::Text,
        "moderators",
        category.id,
        "Owners and moderators only",
        true,
    )
    .await?;

    // Members see announcements but may not post there.
    let announcements = create(
        ChannelKind::Text,
        "announcements",
        category.id,
        "News from the team",
        true,
    )
    .await?;
    let member_role = ready
        .roles
        .iter()
        .find(|r| r.is_default)
        .context("no default role")?;
    owner
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: ChannelOverrideSubject {
                channel_id: announcements,
                role_id: Some(member_role.id),
                user_id: None,
            },
            permissions: vec![ChannelPermission::ViewChannel],
        })
        .await?;
    owner
        .request::<SendMessage>(SendMessageParams {
            channel_id: announcements,
            content: "Welcome! Announcements land here.".into(),
            files: Vec::new(),
        })
        .await?;

    let text_category = ready
        .channels
        .iter()
        .find(|c| c.name == "General Text")
        .and_then(|c| c.category_id)
        .context("no General Text channel")?;
    let history = create(
        ChannelKind::Text,
        "history",
        text_category,
        "A long conversation",
        false,
    )
    .await?;

    // Members may join the stage but not speak: their token has no
    // microphone.
    let stage = create(ChannelKind::Voice, "stage", category.id, "Listen in", true).await?;
    owner
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: ChannelOverrideSubject {
                channel_id: stage,
                role_id: Some(member_role.id),
                user_id: None,
            },
            permissions: vec![ChannelPermission::ViewChannel, ChannelPermission::Join],
        })
        .await?;
    let mut posters = Vec::new();
    for poster in POSTERS {
        posters.push(connect(&auth, poster, &test_password()).await?);
    }
    for n in 1..=HISTORY_MESSAGES {
        posters[n % posters.len()]
            .0
            .request::<SendMessage>(SendMessageParams {
                channel_id: history,
                content: format!("History message {n}"),
                files: Vec::new(),
            })
            .await?;
    }
    // So the Owner's screenshots show no badge for it.
    owner
        .request::<MarkChannelRead>(MarkReadParams {
            channel_id: history,
        })
        .await?;

    let gallery = create(
        ChannelKind::Text,
        "gallery",
        text_category,
        "Pictures and files",
        false,
    )
    .await?;
    // Exercise both native toolbars with names near their length limits.
    owner
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            name: Some("Weekend Warriors United".into()),
            ..Default::default()
        })
        .await?;
    create(
        ChannelKind::Text,
        "network-and-infrastructure",
        text_category,
        "Home networking",
        false,
    )
    .await?;
    let cat = auth
        .upload(&owner_tokens.token, "cat.png", CAT_PNG.to_vec())
        .await?;
    let cat = owner
        .request::<CreateEmoji>(CreateEmojiParams {
            file_id: cat.id,
            name: "cat".into(),
        })
        .await?;
    let peer_password = test_password();
    let (peer, _, peer_tokens) = connect(&auth, PEER, &peer_password).await?;
    let mut files = Vec::new();
    for (name, bytes) in [
        ("ripcord-logo.png", LOGO_PNG.to_vec()),
        ("release-notes.txt", NOTES_TXT.as_bytes().to_vec()),
        ("recording.wav", recording()),
    ] {
        files.push(auth.upload(&peer_tokens.token, name, bytes).await?.id);
    }
    let post = peer
        .request::<SendMessage>(SendMessageParams {
            channel_id: gallery,
            content: "The new logo, and the release notes for Friday.".into(),
            files,
        })
        .await?;
    let cat = format!("<:cat:{}>", cat.id);
    let reactions = [
        (&owner, "👍"),
        (&posters[0].0, "👍"),
        (&posters[1].0, "🎉"),
        (&owner, cat.as_str()),
    ];
    for (member, emoji) in reactions {
        member
            .request::<ToggleReaction>(ToggleReactionParams {
                message_id: post.id,
                emoji: emoji.into(),
            })
            .await?;
    }
    owner
        .request::<MarkChannelRead>(MarkReadParams {
            channel_id: gallery,
        })
        .await?;
    let visitor_password = test_password();
    let (_, visitor, _) = connect(&auth, VISITOR, &visitor_password).await?;
    owner
        .request::<RemoveUserRole>(UserRoleParams {
            user_id: visitor.me.id,
            role_id: member_role.id,
        })
        .await?;
    drop((owner, posters, peer));
    // Chosen away is stored, so Tone shows away while ripcord-voice-peer
    // keeps them connected.
    let voice_password = test_password();
    connect(&auth, VOICE_PEER, &voice_password)
        .await?
        .0
        .request::<SetStatus>(SetStatusParams {
            status: PresenceStatus::Away,
            auto: false,
        })
        .await?;

    let server = url
        .strip_prefix("http://")
        .context("the server URL must be http://")?
        .to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    println!("RIPCORD_OWNER_IDENTITY={}", OWNER.0);
    println!("RIPCORD_OWNER_PASSWORD={owner_password}");
    println!("RIPCORD_PEER_IDENTITY={}", PEER.0);
    println!("RIPCORD_PEER_PASSWORD={peer_password}");
    println!("RIPCORD_VISITOR_IDENTITY={}", VISITOR.0);
    println!("RIPCORD_VISITOR_PASSWORD={visitor_password}");
    println!("RIPCORD_VOICE_PEER_IDENTITY={}", VOICE_PEER.0);
    println!("RIPCORD_VOICE_PEER_PASSWORD={voice_password}");
    println!("RIPCORD_PROXY_URL=http://{}", listener.local_addr()?);

    let control = PathBuf::from(control_dir);
    let speaker = stage_speaker(&auth, &owner_tokens, stage, control.join("stage-speaker"));
    tokio::pin!(speaker);
    let flag = control.join("proxy-down");
    let rtc_flag = control.join("rtc-down");
    let (down_tx, down) = watch::channel((false, false));
    tokio::spawn(async move {
        loop {
            let is_down = (flag.exists(), rtc_flag.exists());
            down_tx.send_if_modified(|down| std::mem::replace(down, is_down) != is_down);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    loop {
        let (inbound, _) = tokio::select! {
            result = &mut speaker => return result,
            accepted = listener.accept() => accepted?,
        };
        if down.borrow().0 {
            continue;
        }
        let (server, mut down) = (server.clone(), down.clone());
        tokio::spawn(async move {
            // URLSession can send an absolute URL in the upgrade request.
            let mut inbound = BufReader::new(inbound);
            let mut request = String::new();
            if inbound.read_line(&mut request).await.is_err() {
                return;
            }
            let is_rtc = request
                .split_whitespace()
                .nth(1)
                .and_then(|url| url.parse::<axum::http::Uri>().ok())
                .is_some_and(|url| url.path().starts_with("/rtc"));
            let blocked = |&(all, rtc): &(bool, bool)| all || (rtc && is_rtc);
            if blocked(&down.borrow()) {
                return;
            }
            let Ok(mut outbound) = TcpStream::connect(&server).await else {
                return;
            };
            if outbound.write_all(request.as_bytes()).await.is_err() {
                return;
            }
            tokio::select! {
                _ = copy_bidirectional(&mut inbound, &mut outbound) => {}
                _ = down.wait_for(blocked) => {}
            }
        });
    }
}

/// `stage-speaker` holds a user ID and optionally a grant change. Removing
/// it restores the role's normal listen-only permissions.
async fn stage_speaker(auth: &Auth, tokens: &Tokens, stage: i64, flag: PathBuf) -> Result<()> {
    use ChannelPermission::{Join, ShareScreen, Speak, ViewChannel, Webcam};
    let mut previous = None;
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let current = match std::fs::read_to_string(&flag) {
            Ok(value) => Some(value),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if current == previous {
            continue;
        }
        let (owner, _, _) = auth.connect(&tokens.token).await?;
        let command = current.as_ref().or(previous.as_ref()).unwrap();
        let (id, mode) = command.split_once(' ').unwrap_or((command, ""));
        let subject = ChannelOverrideSubject {
            channel_id: stage,
            user_id: Some(id.parse()?),
            role_id: None,
        };
        if current.is_some() {
            let permissions = match mode {
                "" => vec![ViewChannel, Join, Speak],
                "video" => vec![ViewChannel, Join, Speak, Webcam],
                "screen" => vec![ViewChannel, Join, ShareScreen],
                "no-join" => vec![ViewChannel],
                _ => bail!("unknown stage grant"),
            };
            owner
                .request::<SetChannelOverride>(SetChannelOverrideParams {
                    subject,
                    permissions,
                })
                .await?;
        } else {
            owner.request::<DeleteChannelOverride>(subject).await?;
        }
        previous = current;
    }
}

/// Registers a member, names them, and returns their connection, snapshot,
/// and tokens.
async fn connect(
    auth: &Auth,
    (identity, name): (&str, &str),
    password: &str,
) -> Result<(ripcord_client::Connection, Ready, Tokens)> {
    let request = LoginRequest {
        identity: identity.into(),
        password: password.into(),
        ..Default::default()
    };
    let LoginResponse::Ok(tokens) = auth.login(&request).await? else {
        bail!("{identity} has 2FA");
    };
    let (connection, ready, _) = auth.connect(&tokens.token).await?;
    connection
        .request::<UpdateProfile>(UpdateProfileParams {
            name: Some(name.into()),
            ..Default::default()
        })
        .await?;
    Ok((connection, ready, tokens))
}
