//! The version 1 wire contract with apps and servers already deployed.
//!
//! Each sample is JSON an older peer sends. It must still decode, and
//! encoding it again must keep every field and value the older peer reads.
//! When a test here fails, add an optional field or a new name. Never edit a
//! sample to match the code; add samples for new names.

use std::{collections::BTreeSet, fs, path::Path};

use ripcord_protocol::{
    ErrorBody, Event, Method, ServerInfo, TempFile, Tokens, diagnostics::rpc_name, each_method,
    http::*, methods::*, voice::*,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

/// Whether `new` still has everything in `old`. Extra object fields are fine.
fn keeps(old: &Value, new: &Value) -> bool {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => old
            .iter()
            .all(|(key, value)| new.get(key).is_some_and(|new| keeps(value, new))),
        (Value::Array(old), Value::Array(new)) => {
            old.len() == new.len() && old.iter().zip(new).all(|(old, new)| keeps(old, new))
        }
        _ => old == new,
    }
}

fn survives<T: Serialize + DeserializeOwned>(what: &str, sample: &Value) {
    let decoded: T = serde_json::from_value(sample.clone())
        .unwrap_or_else(|e| panic!("{what}: older peers send {sample}, which fails: {e}"));
    let encoded = serde_json::to_value(decoded).unwrap();
    assert!(
        keeps(sample, &encoded),
        "{what}: older peers read {sample}, but it is now {encoded}"
    );
}

struct Samples {
    server: Value,
    member: Value,
    role: Value,
    category: Value,
    channel: Value,
    access: Value,
    direct: Value,
    invite: Value,
    message: Value,
    emoji: Value,
    read: Value,
    voice: Value,
    tokens: Value,
}

fn samples() -> Samples {
    let file = json!({"id": 8, "name": "0190-a.png", "originalName": "a.png",
        "mimeType": "image/png", "size": 3, "accessToken": "t"});
    Samples {
        server: json!({"id": "s", "name": "n", "description": "d", "version": "1",
            "hasPassword": true, "allowNewUsers": true, "logo": file,
            "separateRegistration": true}),
        member: json!({"id": 2, "name": "m", "bio": "b", "bannerColor": "#fff",
            "roleIds": [2], "banned": false, "status": "online", "createdAt": 1,
            "avatar": file, "banner": file}),
        role: json!({"id": 3, "name": "r", "color": "#fff", "isDefault": false,
            "isPersistent": true, "permissions": ["SEND_MESSAGES", "REACT_TO_MESSAGES",
            "UPLOAD_FILES", "JOIN_VOICE_CHANNELS", "SHARE_SCREEN", "ENABLE_WEBCAM",
            "MANAGE_CHANNELS", "MANAGE_CHANNEL_PERMISSIONS", "MANAGE_CATEGORIES",
            "MANAGE_ROLES", "MANAGE_EMOJIS", "MANAGE_SETTINGS", "MANAGE_USERS",
            "MANAGE_MESSAGES", "MANAGE_STORAGE", "MANAGE_INVITES", "MANAGE_UPDATES",
            "MANAGE_PLUGINS", "EXECUTE_PLUGIN_COMMANDS"]}),
        category: json!({"id": 1, "name": "c", "position": 1}),
        channel: json!({"id": 5, "kind": "text", "name": "x", "topic": "t",
            "private": true, "position": 0, "categoryId": 1, "voiceBitrate": 64000,
            "voiceDtx": true}),
        access: json!({"channelId": 5, "permissions": ["VIEW_CHANNEL", "SEND_MESSAGES",
            "JOIN", "SPEAK", "SHARE_SCREEN", "WEBCAM"]}),
        direct: json!({"id": -3, "kind": "direct", "name": "g", "memberIds": [2, 3],
            "lastMessageAt": 4, "createdAt": 3}),
        invite: json!({"id": 1, "code": "c", "creatorId": 2, "maxUses": 1, "uses": 0,
            "expiresAt": 9, "createdAt": 1}),
        message: json!({"id": 9, "channelId": 5, "userId": 2, "content": "hi <@2>",
            "editable": true, "createdAt": 1, "updatedAt": 2, "files": [file],
            "reactions": [{"userId": 2, "emoji": "👍", "createdAt": 2}],
            "preview": {"url": "https://example.org/a", "title": "A", "siteName": "E",
                "description": "d", "image": "/preview-image?url=x", "video": true}}),
        emoji: json!({"id": 4, "name": "party", "file": file, "userId": 2, "createdAt": 1}),
        read: json!({"channelId": 5, "lastReadMessageId": 9, "unreadCount": 1}),
        voice: json!({"channelId": 2, "userId": 2, "state": {"micMuted": true,
            "soundMuted": true, "webcamEnabled": true, "sharingScreen": true}}),
        tokens: json!({"token": "a", "refreshToken": "b"}),
    }
}

/// Each method's params (`p`) and result (`ok`).
fn method_samples() -> Vec<(&'static str, Value, Value)> {
    let s = samples();
    let none = json!({});
    let password = json!({"password": "p"});
    let password_code = json!({"password": "p", "code": "c"});
    let user = json!({"userId": 2});
    let moderate = json!({"userId": 2, "reason": "r"});
    let role = json!({"roleId": 3});
    let user_role = json!({"userId": 2, "roleId": 3});
    let channel = json!({"channelId": 5});
    let message = json!({"messageId": 9});
    let reaction = json!({"messageId": 9, "emoji": "👍"});
    let image = json!({"fileId": "f"});
    let storage = json!({"uploadsEnabled": true, "maxFileSize": 1, "quota": 2,
        "quotaPerUser": 3, "overflowAction": "deleteOldFiles"});
    let join = json!({"channelId": 2, "micMuted": true, "soundMuted": true});
    let joined = json!({"channelId": 2, "token": "t", "identity": "user-2",
        "room": "voice-2", "sources": ["microphone", "camera", "screen_share",
        "screen_share_audio"], "members": [s.voice], "restored": true});
    let voice_state = s.voice["state"].clone();
    vec![
        (
            "auth.changePassword",
            json!({"currentPassword": "a", "newPassword": "b"}),
            s.tokens.clone(),
        ),
        ("auth.signOutEverywhere", none.clone(), none.clone()),
        ("auth.totp.status", none.clone(), json!({"enabled": true})),
        (
            "auth.totp.setup",
            password,
            json!({"setupToken": "t", "secret": "s", "uri": "u", "recoveryCodes": ["c"]}),
        ),
        (
            "auth.totp.confirm",
            json!({"setupToken": "t", "code": "c"}),
            s.tokens.clone(),
        ),
        ("auth.totp.disable", password_code.clone(), s.tokens.clone()),
        (
            "auth.totp.regenerateRecoveryCodes",
            password_code,
            json!({"recoveryCodes": ["c"]}),
        ),
        ("server.claimOwnership", json!({"token": "t"}), none.clone()),
        (
            "server.updateSettings",
            json!({"name": "n", "description": "d", "password": "p", "allowNewUsers": true}),
            s.server.clone(),
        ),
        (
            "invites.create",
            json!({"code": "c", "maxUses": 1, "expiresAt": 9}),
            s.invite.clone(),
        ),
        ("invites.list", none.clone(), json!([s.invite])),
        ("invites.delete", json!({"inviteId": 1}), none.clone()),
        ("roles.create", none.clone(), s.role.clone()),
        (
            "roles.update",
            json!({"roleId": 3, "name": "r", "color": "#fff", "permissions": ["MANAGE_ROLES"]}),
            s.role.clone(),
        ),
        ("roles.delete", role.clone(), none.clone()),
        ("roles.setDefault", role, none.clone()),
        ("users.addRole", user_role.clone(), none.clone()),
        ("users.removeRole", user_role, none.clone()),
        (
            "categories.create",
            json!({"name": "c"}),
            s.category.clone(),
        ),
        (
            "categories.update",
            json!({"categoryId": 1, "name": "c"}),
            s.category.clone(),
        ),
        ("categories.delete", json!({"categoryId": 1}), none.clone()),
        (
            "categories.reorder",
            json!({"categoryIds": [1]}),
            none.clone(),
        ),
        (
            "channels.create",
            json!({"kind": "voice", "name": "x", "categoryId": 1}),
            s.channel.clone(),
        ),
        (
            "channels.update",
            json!({"channelId": 5, "name": "x", "topic": "t", "private": true,
                "voiceBitrate": 64000, "voiceDtx": true}),
            s.channel.clone(),
        ),
        ("channels.delete", channel.clone(), none.clone()),
        (
            "channels.reorder",
            json!({"categoryId": 1, "channelIds": [5]}),
            none.clone(),
        ),
        (
            "channels.getOverrides",
            channel.clone(),
            json!([{"roleId": 3, "permissions": ["JOIN"]}, {"userId": 2, "permissions": []}]),
        ),
        (
            "channels.setOverride",
            json!({"channelId": 5, "roleId": 3, "userId": 2, "permissions": ["JOIN"]}),
            none.clone(),
        ),
        (
            "channels.deleteOverride",
            json!({"channelId": 5, "roleId": 3, "userId": 2}),
            none.clone(),
        ),
        (
            "users.updateProfile",
            json!({"name": "m", "bio": "b", "bannerColor": "#fff"}),
            s.member.clone(),
        ),
        (
            "users.setStatus",
            json!({"status": "away", "auto": true}),
            json!({"status": "idle"}),
        ),
        ("users.unban", user.clone(), none.clone()),
        ("users.delete", user, none.clone()),
        (
            "users.resetPassword",
            json!({"userId": 2, "ownerPassword": "p", "ownerCode": "c", "newPassword": "n"}),
            none.clone(),
        ),
        (
            "users.resetTotp",
            json!({"userId": 2, "ownerPassword": "p", "ownerCode": "c"}),
            none.clone(),
        ),
        ("users.kick", moderate.clone(), none.clone()),
        ("users.ban", moderate, none.clone()),
        (
            "directs.send",
            json!({"peerId": 3, "content": "hi", "files": ["f"]}),
            s.message.clone(),
        ),
        (
            "directs.createGroup",
            json!({"userIds": [3, 4], "name": "g"}),
            s.direct.clone(),
        ),
        (
            "directs.renameGroup",
            json!({"channelId": -3, "name": "g"}),
            s.direct.clone(),
        ),
        ("directs.leaveGroup", json!({"channelId": -3}), none.clone()),
        (
            "directs.markRead",
            json!({"channelId": -3, "messageId": -1}),
            s.read.clone(),
        ),
        (
            "directs.setBlock",
            json!({"userId": 3, "blocked": true}),
            none.clone(),
        ),
        (
            "messages.send",
            json!({"channelId": 5, "content": "hi", "files": ["f"]}),
            s.message.clone(),
        ),
        (
            "messages.edit",
            json!({"messageId": 9, "content": "hi"}),
            s.message.clone(),
        ),
        ("messages.delete", message.clone(), none.clone()),
        ("messages.removePreview", message, s.message.clone()),
        (
            "messages.list",
            json!({"channelId": 5, "before": "b", "limit": 50}),
            json!({"messages": [s.message], "nextCursor": "n"}),
        ),
        (
            "messages.toggleReaction",
            reaction.clone(),
            s.message.clone(),
        ),
        ("messages.removeReaction", reaction, s.message.clone()),
        ("messages.typing", channel.clone(), none.clone()),
        ("channels.markRead", channel.clone(), s.read.clone()),
        ("channels.rotateFileAccessToken", channel, none.clone()),
        ("files.deleteTemporary", image.clone(), none.clone()),
        ("files.delete", json!({"fileId": 8}), none.clone()),
        (
            "files.refreshAccessTokens",
            json!({"fileIds": [8]}),
            json!([{"fileId": 8, "accessToken": "t"}]),
        ),
        (
            "emojis.create",
            json!({"fileId": "f", "name": "party"}),
            s.emoji.clone(),
        ),
        (
            "emojis.rename",
            json!({"emojiId": 4, "name": "party"}),
            s.emoji.clone(),
        ),
        ("emojis.delete", json!({"emojiId": 4}), none.clone()),
        ("users.setAvatar", image.clone(), s.member.clone()),
        ("users.setBanner", image.clone(), s.member.clone()),
        ("server.setLogo", image, s.server.clone()),
        ("server.getStorage", none.clone(), storage.clone()),
        (
            "server.updateStorage",
            json!({"uploadsEnabled": true, "maxFileSize": 1, "quota": 2, "quotaPerUser": 3,
                "overflowAction": "prevent"}),
            storage,
        ),
        (
            "voiceAlerts.get",
            json!({"deviceId": "d"}),
            json!({"enabled": true, "eligibleChannelIds": [2, 5], "channelIds": [2]}),
        ),
        (
            "voiceAlerts.set",
            json!({"deviceId": "d", "registration": {"channelIds": [2],
                "deviceToken": "a", "refreshToken": "b"}}),
            none.clone(),
        ),
        (
            "push.get",
            json!({"deviceId": "d"}),
            json!({"enabled": true, "eligibleVoiceChannelIds": [2], "eligibleTextChannelIds": [5],
                "preferences": {"directMessages": true, "defaultText": "mentions",
                "textOverrides": [{"channelId": 5, "mode": "off"}], "voiceChannelIds": []}}),
        ),
        (
            "push.set",
            json!({"deviceId": "d", "registration": {"deviceToken": "a", "refreshToken": "b",
                "preferences": {"directMessages": false, "defaultText": "all",
                "textOverrides": [], "voiceChannelIds": [2]}}}),
            none.clone(),
        ),
        ("voice.join", join.clone(), joined.clone()),
        ("voice.restoreOrJoin", join, joined),
        ("voice.leave", none.clone(), none.clone()),
        (
            "voice.updateState",
            json!({"micMuted": true, "soundMuted": true}),
            voice_state,
        ),
        (
            "voice.watch",
            json!({"publisherId": 2, "source": "camera"}),
            none.clone(),
        ),
        (
            "voice.watchTrack",
            json!({"publisherId": 2, "source": "screen_share", "watching": true, "automatic": true}),
            none,
        ),
    ]
}

fn event_samples() -> Vec<(&'static str, Value)> {
    let s = samples();
    let id = json!({"id": 5});
    let mut group = s.direct.clone();
    group["kind"] = json!("groupDirect");
    let mut away = s.member.clone();
    away["status"] = json!("away");
    vec![
        (
            "ready",
            json!({"protocolVersion": 1, "server": s.server,
                "me": {"id": 2, "identity": "m", "mustChangePassword": false,
                    "totpEnabled": true, "resetNotices": ["n"]},
                "roles": [s.role], "members": [s.member], "categories": [s.category],
                "channels": [s.channel], "directs": [s.direct], "blockedUserIds": [4],
                "channelPermissions": [s.access], "emojis": [s.emoji],
                "readStates": [s.read], "voice": [s.voice]}),
        ),
        // The least an older server sends.
        (
            "ready",
            json!({"protocolVersion": 1, "server": {"id": "s", "name": "n", "version": "1",
                "hasPassword": false, "allowNewUsers": true},
                "me": {"id": 2, "identity": "m", "mustChangePassword": false,
                    "totpEnabled": false}}),
        ),
        ("user.created", s.member.clone()),
        ("user.updated", away),
        ("user.presence", json!({"userId": 2, "status": "offline"})),
        ("user.deleted", id.clone()),
        ("server.updated", s.server),
        ("role.created", s.role.clone()),
        ("role.updated", s.role),
        ("role.deleted", id.clone()),
        ("category.created", s.category.clone()),
        ("category.updated", s.category),
        ("category.deleted", id.clone()),
        ("channel.created", s.channel.clone()),
        ("channel.updated", s.channel),
        ("channel.deleted", id.clone()),
        ("channel.permissions", json!({"channels": [s.access]})),
        ("direct.updated", group),
        ("direct.historyChanged", json!({"channelId": -3})),
        ("direct.removed", id.clone()),
        (
            "direct.blockChanged",
            json!({"userId": 4, "blocked": false}),
        ),
        ("channel.readState", s.read),
        ("channel.fileAccess", json!({"channelId": 5})),
        ("message.created", s.message.clone()),
        ("message.updated", s.message),
        ("message.deleted", json!({"id": 9, "channelId": 5})),
        ("message.typing", json!({"channelId": 5, "userId": 2})),
        ("emoji.created", s.emoji.clone()),
        ("emoji.updated", s.emoji),
        ("emoji.deleted", id),
        ("voice.joined", s.voice.clone()),
        ("voice.left", json!({"channelId": 2, "userId": 2})),
        ("voice.state", s.voice),
        ("voice.watcher", json!({"channelId": 2, "joined": true})),
    ]
}

#[test]
fn events_stay_compatible() {
    let samples = event_samples();
    for (name, data) in &samples {
        survives::<Event>(name, &json!({"e": name, "d": data}));
    }
    let sampled: BTreeSet<_> = samples.iter().map(|(name, _)| *name).collect();
    let known: BTreeSet<_> = Event::NAMES.iter().copied().collect();
    assert_eq!(sampled, known, "every event needs a sample");
}

#[test]
fn methods_stay_compatible() {
    fn check<M: Method>(samples: &mut Vec<(&'static str, Value, Value)>) {
        let at = samples
            .iter()
            .position(|(name, ..)| *name == M::NAME)
            .unwrap_or_else(|| panic!("{} needs a sample", M::NAME));
        let (name, params, ok) = samples.swap_remove(at);
        survives::<M::Params>(&format!("{name} params"), &params);
        survives::<M::Output>(&format!("{name} result"), &ok);
    }
    macro_rules! check_all {
        ($($method:ident,)*) => {{
            let mut samples = method_samples();
            $(check::<$method>(&mut samples);)*
            samples
        }};
    }
    let left = each_method!(check_all);
    assert!(left.is_empty(), "older clients still call {left:?}");
}

#[test]
fn http_bodies_stay_compatible() {
    let s = samples();
    survives::<ServerInfo>("GET /info", &s.server);
    for mode in ["signIn", "register"] {
        survives::<LoginRequest>(
            "POST /login",
            &json!({"identity": "m", "password": "p", "invite": "i", "serverPassword": "s",
                "mode": mode}),
        );
    }
    survives::<LoginResponse>(
        "POST /login reply",
        &json!({"status": "ok", "token": "a", "refreshToken": "b"}),
    );
    survives::<LoginResponse>(
        "POST /login reply",
        &json!({"status": "twoFactorRequired", "challengeToken": "c"}),
    );
    survives::<Verify2faRequest>(
        "POST /verify-2fa",
        &json!({"challengeToken": "c", "code": "1", "isRecoveryCode": true}),
    );
    survives::<Tokens>("POST /refresh reply", &s.tokens);
    survives::<RefreshRequest>("POST /refresh", &json!({"refreshToken": "b"}));
    survives::<TempFile>(
        "POST /upload reply",
        &json!({"id": "f", "originalName": "a.png", "size": 3, "md5": "m", "extension": ".png"}),
    );
    for code in [
        "bad_request",
        "unauthorized",
        "forbidden",
        "not_found",
        "conflict",
        "rate_limited",
        "unknown_method",
        "internal",
    ] {
        survives::<ErrorBody>(
            code,
            &json!({"code": code, "message": "m", "field": "f", "retryAfterMs": 1}),
        );
    }
}

fn rust_sources(dir: &str) -> String {
    fn read(dir: &Path, out: &mut String) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                read(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push_str(&fs::read_to_string(path).unwrap());
            }
        }
    }
    let mut out = String::new();
    read(Path::new(dir), &mut out);
    out
}

/// `diagnostics::rpc_name` logs an unregistered method as `unknown`.
#[test]
fn every_declared_method_is_registered() {
    let mut declared = 0;
    for line in rust_sources("src").lines() {
        let line = line.trim();
        let line = line.strip_prefix("method!(").unwrap_or(line);
        let name = match line.strip_prefix("const NAME: &'static str = \"") {
            Some(rest) => rest.strip_suffix("\";"),
            // `Type, "wire.name", Params => Output`
            None if line.contains(" => ") => line.split('"').nth(1),
            None => None,
        };
        if let Some(name) = name.filter(|name| name.contains('.')) {
            declared += 1;
            assert_eq!(rpc_name(name), name, "add {name} to each_method!");
        }
    }
    assert_eq!(declared, method_samples().len());
}

/// A scenario in `crates/e2e` or a desktop flow must call each method.
#[test]
fn every_method_has_an_end_to_end_call() {
    // The desktop flows reach this one through the watch buttons.
    const THROUGH_UI: &[&str] = &["VoiceWatchTrack"];
    let suites = rust_sources("../e2e/src") + &rust_sources("../desktop/tests");
    macro_rules! idents {
        ($($method:ident,)*) => { [$(stringify!($method),)*] };
    }
    let missing: Vec<_> = each_method!(idents)
        .into_iter()
        .filter(|method| !THROUGH_UI.contains(method))
        .filter(|method| !suites.contains(&format!("::<{method}>")))
        .collect();
    assert!(missing.is_empty(), "add an e2e scenario for {missing:?}");
}
