//! Scenarios for s2: messages, reactions with custom emoji, read state,
//! uploads and `/public`, private channel attachments and event
//! isolation, stored images, and v2.8 HTML served as Markdown. Each scenario
//! makes its own channels, so their histories do not mix.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use anyhow::{Context, Result, bail};
use ripcord_client::{
    Auth, Client, Connection, Events,
    protocol::{
        ChannelKind, ChannelPermission, Empty, ErrorCode, Event, FileRef, Message, Permission,
        Ready, StorageOverflowAction, StorageSettings, Tokens, methods::*,
    },
};

use crate::{
    Env,
    support::{
        collect_until, connect, ensure, expect_err, login, password_for, test_password, wait_for,
        wait_until,
    },
};

struct User {
    tokens: Tokens,
    conn: Connection,
    ready: Ready,
    events: Events,
}

const OWNER: &str = "olive";

/// Reuse the fixture Owner's session and sign each other account in once.
async fn user(auth: &Auth, identity: &str, owner: &Tokens) -> Result<User> {
    static TOKENS: OnceLock<Mutex<HashMap<String, Tokens>>> = OnceLock::new();
    let cache = TOKENS.get_or_init(Mutex::default);
    let cached = cache.lock().expect("tokens lock").get(identity).cloned();
    let tokens = match cached {
        Some(tokens) => tokens,
        None if identity == OWNER => owner.clone(),
        None => {
            let username = format!("msg-{identity}");
            let tokens = login(auth, &username, &password_for(&username)).await?;
            cache
                .lock()
                .expect("tokens lock")
                .insert(identity.into(), tokens.clone());
            tokens
        }
    };
    let (conn, ready, events) = auth.connect(&tokens.token).await?;
    Ok(User {
        tokens,
        conn,
        ready,
        events,
    })
}

/// Creates a text channel in the first category, private or not.
async fn channel(owner: &User, name: &str, private: bool) -> Result<i64> {
    let category_id = owner.ready.categories.first().context("no category")?.id;
    let channel = owner
        .conn
        .request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Text,
            name: name.into(),
            category_id,
        })
        .await?;
    if private {
        owner
            .conn
            .request::<UpdateChannel>(UpdateChannelParams {
                channel_id: channel.id,
                private: Some(true),
                ..Default::default()
            })
            .await?;
    }
    Ok(channel.id)
}

/// Waits for the receiver to lose sight of a channel that was created
/// public and then made private, so later events are about the private one.
async fn hidden(events: &mut Events, channel_id: i64) -> Result<()> {
    wait_for(events, |e| {
        matches!(e, Event::ChannelDeleted(d) if d.id == channel_id).then_some(())
    })
    .await
}

/// Lets one user view and send in a private channel.
async fn grant(owner: &User, channel_id: i64, user_id: i64) -> Result<()> {
    owner
        .conn
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: ChannelOverrideSubject {
                channel_id,
                role_id: None,
                user_id: Some(user_id),
            },
            permissions: vec![
                ChannelPermission::ViewChannel,
                ChannelPermission::SendMessages,
            ],
        })
        .await?;
    Ok(())
}

pub(crate) async fn send(
    conn: &Connection,
    channel_id: i64,
    content: &str,
) -> Result<Message, ripcord_client::Error> {
    conn.request::<SendMessage>(SendMessageParams {
        channel_id,
        content: content.into(),
        files: vec![],
    })
    .await
}

async fn created(events: &mut Events, message_id: i64) -> Result<Message> {
    wait_for(events, |e| match e {
        Event::MessageCreated(m) if m.id == message_id => Some(m.clone()),
        _ => None,
    })
    .await
}

async fn updated(events: &mut Events, message_id: i64) -> Result<Message> {
    wait_for(events, |e| match e {
        Event::MessageUpdated(m) if m.id == message_id => Some(m.clone()),
        _ => None,
    })
    .await
}

fn http() -> reqwest::Client {
    reqwest::Client::new()
}

/// Bytes that differ at every offset, so a wrong range shows.
fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

pub async fn direct_chat(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let mut owner = user(&auth, OWNER, &env.owner).await?;
    let mut a = user(&auth, "dm-author", &env.owner).await?;
    let other = user(&auth, "dm-outside", &env.owner).await?;
    let upload = auth
        .upload(&a.tokens.token, "private.txt", sample(12))
        .await?;
    expect_err(
        a.conn
            .request::<SendDirect>(SendDirectParams {
                peer_id: owner.ready.me.id,
                content: "file".into(),
                files: vec![upload.id],
            })
            .await,
        ErrorCode::Forbidden,
    )?;
    let message = a
        .conn
        .request::<SendDirect>(SendDirectParams {
            peer_id: owner.ready.me.id,
            content: "first".into(),
            files: vec![],
        })
        .await?;
    let channel_id = message.channel_id;
    let message_id = message.id;
    let edit = EditMessageParams {
        message_id,
        content: "after".into(),
    };
    let delete = MessageIdParams { message_id };
    let react = ToggleReactionParams {
        message_id,
        emoji: "👍".into(),
    };
    let typing = TypingParams { channel_id };
    expect_err(
        other.conn.request::<ToggleReaction>(react.clone()).await,
        ErrorCode::NotFound,
    )?;
    expect_err(
        other.conn.request::<RemoveReaction>(react.clone()).await,
        ErrorCode::NotFound,
    )?;
    expect_err(
        other.conn.request::<SignalTyping>(typing).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        owner.conn.request::<EditMessage>(edit.clone()).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        owner.conn.request::<DeleteMessage>(delete).await,
        ErrorCode::Forbidden,
    )?;
    a.conn.request::<SignalTyping>(typing).await?;
    wait_for(&mut owner.events, |e| matches!(e, Event::MessageTyping(t) if t.channel_id == channel_id && t.user_id == a.ready.me.id).then_some(())).await?;
    a.conn.request::<EditMessage>(edit.clone()).await?;
    ensure(
        updated(&mut owner.events, message_id).await?.content == "after",
        "missing author edit",
    )?;
    let reacted = owner.conn.request::<ToggleReaction>(react.clone()).await?;
    ensure(
        matches!(reacted.reactions.as_slice(), [r] if r.user_id == owner.ready.me.id && r.emoji == "👍"),
        "missing DM reaction",
    )?;
    wait_for(&mut a.events, |e| {
        matches!(e, Event::MessageUpdated(m) if *m == reacted).then_some(())
    })
    .await?;
    let both = a.conn.request::<ToggleReaction>(react.clone()).await?;
    ensure(both.reactions.len() == 2, "expected two thumbs up")?;
    for events in [&mut owner.events, &mut a.events] {
        wait_for(events, |e| {
            matches!(e, Event::MessageUpdated(m) if *m == both).then_some(())
        })
        .await?;
    }
    let block = |blocked| SetDirectBlockParams {
        user_id: a.ready.me.id,
        blocked,
    };
    owner.conn.request::<SetDirectBlock>(block(true)).await?;
    for conn in [&owner.conn, &a.conn] {
        let denied = expect_err(
            conn.request::<ToggleReaction>(ToggleReactionParams {
                message_id,
                emoji: "🎉".into(),
            })
            .await,
            ErrorCode::Forbidden,
        )?;
        ensure(
            denied.message == "This conversation is unavailable",
            "block direction disclosed",
        )?;
    }
    for (conn, remaining) in [(&owner.conn, Some(a.ready.me.id)), (&a.conn, None)] {
        let after = conn.request::<RemoveReaction>(react.clone()).await?;
        ensure(
            after.reactions.iter().map(|r| r.user_id).eq(remaining),
            "removed the wrong reaction",
        )?;
        for events in [&mut owner.events, &mut a.events] {
            ensure(
                updated(events, message_id).await? == after,
                "missing live removal",
            )?;
        }
        ensure(
            conn.request::<RemoveReaction>(react.clone()).await? == after,
            "repeat changed reactions",
        )?;
        expect_err(
            conn.request::<ToggleReaction>(react.clone()).await,
            ErrorCode::Forbidden,
        )?;
    }
    expect_err(
        a.conn.request::<SignalTyping>(typing).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        a.conn.request::<EditMessage>(edit).await,
        ErrorCode::Forbidden,
    )?;
    owner.conn.request::<SetDirectBlock>(block(false)).await?;
    let stale = a.conn.request::<RemoveReaction>(react.clone()).await?;
    ensure(
        stale.reactions.is_empty(),
        "stale removal added a reaction after unblock",
    )?;
    let restored = owner.conn.request::<ToggleReaction>(react).await?;
    ensure(
        matches!(restored.reactions.as_slice(), [r] if r.user_id == owner.ready.me.id),
        "could not react after unblock",
    )?;
    owner.conn.request::<SetDirectBlock>(block(true)).await?;
    a.conn.request::<DeleteMessage>(delete).await?;
    wait_for(&mut owner.events, |e| {
        matches!(e, Event::MessageDeleted(m) if m.id == message_id).then_some(())
    })
    .await?;
    wait_for(&mut owner.events, |e| {
        matches!(e, Event::ChannelReadState(r) if r.channel_id == channel_id && r.unread_count == 0)
            .then_some(())
    })
    .await
}

pub async fn direct_groups(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let mut owner = user(&auth, OWNER, &env.owner).await?;
    let mut a = user(&auth, "group-a", &env.owner).await?;
    let b = user(&auth, "group-b", &env.owner).await?;
    let mut c = user(&auth, "group-c", &env.owner).await?;
    let (alice, bob, charlie) = (a.ready.me.id, b.ready.me.id, c.ready.me.id);
    let pair = a
        .conn
        .request::<SendDirect>(SendDirectParams {
            peer_id: bob,
            content: "just us".into(),
            files: vec![],
        })
        .await?
        .channel_id;
    let group = |user_ids| CreateGroupParams {
        user_ids,
        name: None,
    };
    for people in [
        vec![bob],
        vec![bob, bob],
        vec![alice, bob],
        (100..110).collect(),
    ] {
        expect_err(
            a.conn.request::<CreateGroup>(group(people)).await,
            ErrorCode::BadRequest,
        )?;
    }
    let trio = group(vec![bob, charlie]);
    let original = a.conn.request::<CreateGroup>(trio.clone()).await?;
    send(&a.conn, original.id, "old group").await?;
    let fresh = a.conn.request::<CreateGroup>(trio.clone()).await?;
    let channel_id = fresh.id;
    let list = |channel_id| ListMessagesParams {
        channel_id,
        before: None,
        limit: None,
    };
    ensure(
        channel_id != original.id
            && fresh.kind == ChannelKind::GroupDirect
            && fresh.member_ids.len() == 3,
        "group reused an existing conversation",
    )?;
    ensure(
        c.conn
            .request::<ListMessages>(list(channel_id))
            .await?
            .messages
            .is_empty(),
        "copied history into a new group",
    )?;
    expect_err(
        c.conn.request::<ListMessages>(list(pair)).await,
        ErrorCode::Forbidden,
    )?;
    let rename = |channel_id, name| RenameGroupParams { channel_id, name };
    expect_err(
        owner
            .conn
            .request::<RenameGroup>(rename(channel_id, None))
            .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        a.conn.request::<RenameGroup>(rename(pair, None)).await,
        ErrorCode::Forbidden,
    )?;
    b.conn
        .request::<RenameGroup>(rename(channel_id, Some("  Trio  ".into())))
        .await?;
    wait_for(&mut c.events, |e| matches!(e, Event::DirectUpdated(d) if d.id == channel_id && d.name.as_deref() == Some("Trio")).then_some(())).await?;
    let cleared = c
        .conn
        .request::<RenameGroup>(rename(channel_id, None))
        .await?;
    ensure(cleared.name.is_none(), "group name persisted")?;
    b.conn
        .request::<SetDirectBlock>(SetDirectBlockParams {
            user_id: charlie,
            blocked: true,
        })
        .await?;
    expect_err(
        a.conn.request::<CreateGroup>(trio).await,
        ErrorCode::Forbidden,
    )?;
    let shared = send(&b.conn, channel_id, "still a group").await?;
    created(&mut c.events, shared.id).await?;

    let (device, _, mut events) = auth.connect(&c.tokens.token).await?;
    let leave = LeaveGroupParams { channel_id };
    tokio::try_join!(
        c.conn.request::<LeaveGroup>(leave),
        send(&a.conn, channel_id, "race")
    )?;
    for stream in [&mut c.events, &mut events] {
        wait_for(stream, |e| {
            matches!(e, Event::DirectRemoved(d) if d.id == channel_id).then_some(())
        })
        .await?;
    }
    wait_for(&mut a.events, |e| matches!(e, Event::DirectUpdated(d) if d.id == channel_id && d.kind == ChannelKind::GroupDirect && d.member_ids.len() == 2).then_some(())).await?;
    expect_err(
        device.request::<ListMessages>(list(channel_id)).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        send(&c.conn, channel_id, "after leaving").await,
        ErrorCode::Forbidden,
    )?;
    let last = send(&a.conn, channel_id, "two remaining").await?;
    let marker = send(&c.conn, original.id, "still here").await?;
    let prior = collect_until(
        &mut events,
        |e| matches!(e, Event::MessageCreated(m) if m.id == marker.id),
    )
    .await?;
    ensure(
        !prior
            .iter()
            .any(|e| matches!(e, Event::MessageCreated(m) if m.channel_id == channel_id)),
        "leaver received messages",
    )?;

    // Bob still belongs to the fresh group, but his last post in the
    // original group outlives his membership there, not his account.
    let public = channel(&owner, "account-removal", false).await?;
    let retained = send(&a.conn, public, "keep this post").await?;
    send(&b.conn, public, "remove this post").await?;
    send(&b.conn, original.id, "before leaving").await?;
    b.conn
        .request::<LeaveGroup>(LeaveGroupParams {
            channel_id: original.id,
        })
        .await?;
    wait_for(&mut a.events, |e| {
        matches!(e, Event::ChannelReadState(r) if r.channel_id == original.id && r.unread_count == 2)
            .then_some(())
    }).await?;
    owner
        .conn
        .request::<DeleteUser>(UserIdParams { user_id: bob })
        .await?;
    let deleted = |e: &Event| matches!(e, Event::UserDeleted(d) if d.id == bob);
    let changes = collect_until(&mut a.events, deleted).await?;
    for id in [channel_id, original.id] {
        ensure(
            changes
                .iter()
                .any(|e| matches!(e, Event::DirectHistoryChanged(d) if d.channel_id == id)),
            "open group history was not invalidated",
        )?;
    }
    ensure(changes.iter().any(|e| matches!(e, Event::DirectUpdated(d) if d.id == channel_id && d.member_ids == [alice])),
        "deleted account remained in the group")?;
    ensure(changes.iter().any(|e| matches!(e, Event::DirectUpdated(d) if d.id == original.id && d.last_message_at == Some(marker.created_at)))
        && changes.iter().any(|e| matches!(e, Event::ChannelReadState(r) if r.channel_id == original.id && r.unread_count == 1)),
        "former member's deleted post still counted as activity or unread")?;
    ensure(
        changes.iter().any(|e| {
            matches!(e, Event::ChannelReadState(r)
            if r.channel_id == public && r.unread_count == 0 && r.preview.is_none())
        }),
        "the author's surviving post must not count as unread",
    )?;
    for stream in [&mut events, &mut owner.events] {
        let changes = collect_until(stream, deleted).await?;
        ensure(
            changes.iter().any(|e| {
                matches!(e, Event::ChannelReadState(r)
                if r.channel_id == public && r.unread_count == 1
                    && r.preview.as_ref().is_some_and(|p| p.message_id == retained.id))
            }),
            "account deletion did not restore the remaining unread preview",
        )?;
        ensure(
            !changes.iter().any(|e| about(e, channel_id)),
            "nonmember received a group update",
        )?;
    }
    expect_err(
        a.conn.request::<ListMessages>(list(pair)).await,
        ErrorCode::Forbidden,
    )?;
    let history = a.conn.request::<ListMessages>(list(channel_id)).await?;
    ensure(
        history.messages.contains(&last) && !history.messages.contains(&shared),
        "wrong retention after account deletion",
    )?;
    ensure(
        a.conn.request::<ListMessages>(list(public)).await?.messages == [retained],
        "channel history should keep only the other member's post",
    )?;
    expect_err(
        send(&a.conn, channel_id, "alone").await,
        ErrorCode::Forbidden,
    )?;
    a.conn.request::<LeaveGroup>(leave).await?;
    expect_err(
        a.conn.request::<ListMessages>(list(channel_id)).await,
        ErrorCode::Forbidden,
    )?;
    Ok(())
}

pub async fn direct_messages(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let mut owner = user(&auth, OWNER, &env.owner).await?;
    let a = user(&auth, "pair-a", &env.owner).await?;
    let mut b = user(&auth, "pair-b", &env.owner).await?;
    let first = |peer_id, text: &str| SendDirectParams {
        peer_id,
        content: text.into(),
        files: vec![],
    };
    expect_err(
        a.conn
            .request::<SendDirect>(first(b.ready.me.id, " "))
            .await,
        ErrorCode::BadRequest,
    )?;
    let (_, ready, _) = auth.connect(&b.tokens.token).await?;
    ensure(ready.directs == Some(vec![]), "invalid send created a DM")?;
    let (one, two) = tokio::try_join!(
        a.conn
            .request::<SendDirect>(first(b.ready.me.id, "hello **there**")),
        b.conn.request::<SendDirect>(first(a.ready.me.id, "hi")),
    )?;
    let channel_id = one.channel_id;
    ensure(
        channel_id == two.channel_id && one.id != two.id,
        "racing sends split the pair",
    )?;
    let prior = collect_until(
        &mut b.events,
        |e| matches!(e, Event::DirectUpdated(d) if d.id == channel_id),
    )
    .await?;
    ensure(
        !prior
            .iter()
            .any(|e| matches!(e, Event::MessageCreated(m) if m.channel_id == channel_id)),
        "message arrived before the inbox entry",
    )?;
    created(&mut b.events, one.id).await?;
    let list = ListMessagesParams {
        channel_id,
        limit: None,
        before: None,
    };
    let page = b.conn.request::<ListMessages>(list.clone()).await?;
    ensure(
        page.messages.len() == 2 && page.messages.contains(&one) && page.messages.contains(&two),
        "lost first send",
    )?;
    expect_err(
        owner.conn.request::<ListMessages>(list).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        send(&owner.conn, channel_id, "owner").await,
        ErrorCode::Forbidden,
    )?;
    let (_, ready, _) = auth.connect(&owner.tokens.token).await?;
    ensure(
        ready.directs == Some(vec![])
            && ready.read_states.iter().all(|r| r.channel_id != channel_id),
        "owner discovered pair",
    )?;
    let (second_device, ready, mut events) = auth.connect(&b.tokens.token).await?;
    ensure(
        ready
            .directs
            .as_ref()
            .is_some_and(|ds| ds.len() == 1 && ds[0].id == channel_id)
            && ready.channels.iter().all(|c| c.id != channel_id),
        "DM missing or visible in channel management",
    )?;
    let late = send(&a.conn, channel_id, "later").await?;
    created(&mut events, late.id).await?;
    let mut before = None;
    for expected in [late.id, one.id.max(two.id), one.id.min(two.id)] {
        let page = second_device
            .request::<ListMessages>(ListMessagesParams {
                channel_id,
                before,
                limit: Some(1),
            })
            .await?;
        ensure(
            matches!(page.messages.as_slice(), [m] if m.id == expected),
            "DM paging skipped or repeated a message",
        )?;
        before = page.next_cursor;
    }
    ensure(before.is_none(), "cursor past the first message")?;
    let seen = |message_id| MarkDirectReadParams {
        channel_id,
        message_id,
    };
    let read = b.conn.request::<MarkDirectRead>(seen(one.id)).await?;
    ensure(read.unread_count == 1, "marked unseen message read")?;
    wait_for(&mut events, |e| {
        matches!(e, Event::ChannelReadState(r) if *r == read).then_some(())
    })
    .await?;
    b.conn.request::<MarkDirectRead>(seen(late.id)).await?;
    let stale = b.conn.request::<MarkDirectRead>(seen(one.id)).await?;
    ensure(
        stale.last_read_message_id == Some(late.id) && stale.unread_count == 0,
        "cursor regressed",
    )?;
    let block = |blocked| SetDirectBlockParams {
        user_id: a.ready.me.id,
        blocked,
    };
    b.conn.request::<SetDirectBlock>(block(true)).await?;
    wait_for(&mut events, |e| {
        matches!(e, Event::DirectBlockChanged(p) if *p == block(true)).then_some(())
    })
    .await?;
    expect_err(
        send(&a.conn, channel_id, "blocked").await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        b.conn
            .request::<SendDirect>(first(a.ready.me.id, "blocked"))
            .await,
        ErrorCode::Forbidden,
    )?;
    let (_, ready, _) = auth.connect(&b.tokens.token).await?;
    ensure(
        ready.blocked_user_ids == vec![a.ready.me.id] && ready.read_states.contains(&stale),
        "reconnect lost block or read",
    )?;
    b.conn.request::<SetDirectBlock>(block(false)).await?;
    send(&a.conn, channel_id, "unblocked").await?;
    owner
        .conn
        .request::<BanUser>(ModerateUserParams {
            user_id: a.ready.me.id,
            reason: None,
        })
        .await?;
    expect_err(
        send(&b.conn, channel_id, "banned").await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        b.conn
            .request::<SendDirect>(first(a.ready.me.id, "banned"))
            .await,
        ErrorCode::Forbidden,
    )?;
    owner
        .conn
        .request::<UnbanUser>(UserIdParams {
            user_id: a.ready.me.id,
        })
        .await?;
    let marker = channel(&owner, "pair-marker", false).await?;
    let before = collect_until(
        &mut owner.events,
        |e| matches!(e, Event::ChannelCreated(c) if c.id == marker),
    )
    .await?;
    ensure(
        !before.iter().any(|e| match e {
            Event::DirectUpdated(_) | Event::DirectBlockChanged(_) => true,
            Event::MessageCreated(m) => m.channel_id == channel_id,
            Event::ChannelReadState(r) => r.channel_id == channel_id,
            _ => false,
        }),
        "owner got private events",
    )
}

pub async fn live_messages(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let olive = user(&auth, OWNER, &env.owner).await?;
    let mut mia = user(&auth, "mia", &env.owner).await?;
    let mut max = user(&auth, "max", &env.owner).await?;
    let channel_id = channel(&olive, "live", false).await?;

    let content = format!("hello **world** <@{}>", max.ready.me.id);
    let sent = send(&mia.conn, channel_id, &content).await?;
    let seen = created(&mut max.events, sent.id).await?;
    ensure(
        seen == sent && seen.content == content && seen.user_id == mia.ready.me.id,
        format!("max sees the message as sent: {seen:?}"),
    )?;

    max.conn
        .request::<SignalTyping>(TypingParams { channel_id })
        .await?;
    let max_id = max.ready.me.id;
    wait_for(&mut mia.events, |e| {
        matches!(e, Event::MessageTyping(t) if t.channel_id == channel_id && t.user_id == max_id)
            .then_some(())
    })
    .await?;

    let edited = mia
        .conn
        .request::<EditMessage>(EditMessageParams {
            message_id: sent.id,
            content: "hello *edited*".into(),
        })
        .await?;
    let seen = updated(&mut max.events, sent.id).await?;
    ensure(
        seen.content == "hello *edited*" && seen.updated_at.is_some() && seen == edited,
        format!("max sees the edit: {seen:?}"),
    )?;

    expect_err(
        max.conn
            .request::<EditMessage>(EditMessageParams {
                message_id: sent.id,
                content: "not mine".into(),
            })
            .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        max.conn
            .request::<DeleteMessage>(MessageIdParams {
                message_id: sent.id,
            })
            .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        send(&mia.conn, channel_id, " \n ").await,
        ErrorCode::BadRequest,
    )?;
    expect_err(
        send(&mia.conn, channel_id, &"a".repeat(4001)).await,
        ErrorCode::BadRequest,
    )?;
    send(&mia.conn, channel_id, &"é".repeat(4000)).await?;

    mia.conn
        .request::<DeleteMessage>(MessageIdParams {
            message_id: sent.id,
        })
        .await?;
    wait_for(&mut max.events, |e| {
        matches!(e, Event::MessageDeleted(d) if d.id == sent.id && d.channel_id == channel_id)
            .then_some(())
    })
    .await?;
    expect_err(
        mia.conn
            .request::<DeleteMessage>(MessageIdParams {
                message_id: sent.id,
            })
            .await,
        ErrorCode::NotFound,
    )?;
    Ok(())
}

/// A dedicated server allows previews from exactly the local fixture port.
pub async fn link_previews(env: &Env) -> Result<()> {
    use crate::support::{start_server, stop_server};
    use axum::{
        Router,
        response::{Html, Redirect},
        routing::get,
    };

    const PIXEL: &[u8] =
        b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let site = format!("http://{}", listener.local_addr()?);
    let fixture_port = listener.local_addr()?.port().to_string();
    let (hit, mut hits) = tokio::sync::mpsc::channel(1);
    let (private, mut private_hits) = tokio::sync::mpsc::channel(1);
    let app = Router::new()
        .route(
            "/private",
            get(move || async move {
                let _ = private.try_send(());
                Html("<title>Private</title>")
            }),
        )
        .route(
            "/short",
            get(|| async { Redirect::temporary("/watch/film") }),
        )
        .route(
            "/watch/film",
            get(|| async {
                Html(
                    r#"<head>
            <meta property="og:title" content="Night &amp; Day">
            <meta property="og:site_name" content="Cinema">
            <meta property="og:type" content="video.movie">
            <meta property="og:description" content="A short film">
            <meta property="og:image" content="still.gif?a=1&amp;b=2">
        </head>"#,
                )
            }),
        )
        .route(
            "/watch/still.gif",
            get(|| async { ([("content-type", "image/gif")], PIXEL) }),
        )
        .route(
            "/plain",
            get(move || async move {
                let _ = hit.send(()).await;
                Html("<head><meta property='og:description' content='No title'></head>")
            }),
        )
        .route("/other", get(|| async { Html("<title>Article</title>") }));
    let fixture = tokio::spawn(async move { axum::serve(listener, app).await });
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let server = start_server(
        &env.server_bin,
        &env.work_dir.join("previews"),
        port,
        &env.work_dir.join("previews.log"),
        &[("RIPCORD_E2E_PREVIEW_PORT", &fixture_port)],
    )
    .await?;
    let origin = format!("http://127.0.0.1:{port}");
    let auth = Auth::new(&origin);
    ripcord_e2e::setup::local(
        &auth,
        &env.work_dir.join("previews"),
        OWNER,
        &test_password(),
    )
    .await?;
    let (_, author, ready, _) = connect(&auth, "author", &test_password()).await?;
    let (_, viewer, peer, mut events) = connect(&auth, "viewer", &test_password()).await?;
    let (_, _, third, _) = connect(&auth, "third", &test_password()).await?;
    // Even a fetch that never produces a card would disclose the private URL.
    let pair = author
        .request::<SendDirect>(SendDirectParams {
            peer_id: peer.me.id,
            content: format!("{site}/private?first"),
            files: vec![],
        })
        .await?;
    let group = author
        .request::<CreateGroup>(CreateGroupParams {
            user_ids: vec![peer.me.id, third.me.id],
            name: None,
        })
        .await?;
    for id in [pair.channel_id, group.id] {
        let dm = send(&author, id, &format!("{site}/private?send={id}")).await?;
        let edited = author
            .request::<EditMessage>(EditMessageParams {
                message_id: dm.id,
                content: format!("{site}/private?edit={id}"),
            })
            .await?;
        ensure(
            dm.preview.is_none() && edited.preview.is_none(),
            "DM preview",
        )?;
    }
    let channel_id = ready
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .context("text channel")?
        .id;
    let link = format!("{site}/short");
    let sent = send(&author, channel_id, &link).await?;
    let message_id = sent.id;
    ensure(
        sent.preview.is_none() && created(&mut events, message_id).await? == sent,
        "message arrives before its card",
    )?;
    let seen = updated(&mut events, message_id).await?;
    let card = seen.preview.context("missing preview")?;
    ensure(
        card.url == link
            && card.title == "Night & Day"
            && card.video
            && card.site_name.as_deref() == Some("Cinema")
            && card.description.as_deref() == Some("A short film")
            && seen.updated_at.is_none(),
        format!("unexpected card: {card:?}"),
    )?;
    let path = card.image.context("missing image")?;
    ensure(
        path.starts_with("/preview-image?url=") && path.contains("&sig="),
        "signed server image path",
    )?;
    let image = http()
        .get(format!("{origin}{path}"))
        .send()
        .await?
        .error_for_status()?;
    ensure(
        image.headers()["content-type"] == "image/gif"
            && image.headers()["x-content-type-options"] == "nosniff"
            && image.headers()["cache-control"]
                .to_str()?
                .contains("max-age=")
            && image.bytes().await? == PIXEL,
        "viewer receives the proxied GIF",
    )?;
    let bad = path.replace("still.gif", "other.gif");
    ensure(
        http().get(format!("{origin}{bad}")).send().await?.status() == 403,
        "signature must bind the URL",
    )?;
    expect_err(
        viewer
            .request::<RemovePreview>(MessageIdParams { message_id })
            .await,
        ErrorCode::Forbidden,
    )?;
    let removed = author
        .request::<RemovePreview>(MessageIdParams { message_id })
        .await?;
    ensure(
        removed == sent && updated(&mut events, message_id).await? == removed,
        "removal leaves the link intact for viewers",
    )?;
    ensure(
        http().get(format!("{origin}{path}")).send().await?.status() == 404,
        "removal invalidates the signed image path",
    )?;
    let edited = author
        .request::<EditMessage>(EditMessageParams {
            message_id,
            content: format!("{site}/other"),
        })
        .await?;
    ensure(
        edited.preview.is_none() && updated(&mut events, message_id).await? == edited,
        "removal survives an edit",
    )?;

    let plain = send(&author, channel_id, &format!("{site}/plain")).await?;
    hits.recv()
        .await
        .context("server never fetched the untitled page")?;
    // A later successful edit exercises refetching and lets the earlier
    // requests finish before we check persisted history.
    let changed = send(&author, channel_id, "no link").await?;
    author
        .request::<EditMessage>(EditMessageParams {
            message_id: changed.id,
            content: format!("[read]({site}/other)"),
        })
        .await?;
    ensure(
        updated(&mut events, changed.id).await?.preview.is_none(),
        "edit arrives before the replacement card",
    )?;
    let article = updated(&mut events, changed.id).await?;
    ensure(
        article
            .preview
            .as_ref()
            .is_some_and(|p| p.title == "Article" && !p.video && p.image.is_none()),
        "edit fetches a compact card",
    )?;
    let history = viewer
        .request::<ListMessages>(ListMessagesParams {
            channel_id,
            before: None,
            limit: None,
        })
        .await?
        .messages;
    ensure(
        history.contains(&article)
            && history.contains(&edited)
            && plain.preview.is_none()
            && history.contains(&plain),
        "history retains the edit and keeps removed and untitled previews absent",
    )?;
    ensure(
        private_hits.try_recv().is_err(),
        "a DM send or edit triggered a preview fetch",
    )?;
    fixture.abort();
    stop_server(server).await
}

pub async fn history_paging(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let olive = user(&auth, OWNER, &env.owner).await?;
    let pat = user(&auth, "pat", &env.owner).await?;
    let channel_id = channel(&olive, "history", false).await?;
    let mut sent = Vec::new();
    for i in 0..25 {
        sent.push(
            send(&olive.conn, channel_id, &format!("message {i}"))
                .await?
                .id,
        );
    }

    let mut seen = Vec::new();
    let mut before = None;
    let mut pages = 0;
    loop {
        pages += 1;
        ensure(pages <= 5, "paging terminates")?;
        let page = pat
            .conn
            .request::<ListMessages>(ListMessagesParams {
                channel_id,
                before: before.clone(),
                limit: Some(10),
            })
            .await?;
        seen.extend(page.messages.iter().map(|m| m.id));
        match page.next_cursor {
            Some(cursor) => before = Some(cursor),
            None => break,
        }
    }
    sent.reverse();
    ensure(
        seen == sent && pages == 3,
        format!("three pages, newest first, no gaps: {seen:?} in {pages} pages"),
    )?;

    let all = pat
        .conn
        .request::<ListMessages>(ListMessagesParams {
            channel_id,
            before: None,
            limit: Some(1000),
        })
        .await?;
    ensure(
        all.messages.len() == 25 && all.next_cursor.is_none(),
        "an oversized limit returns everything up to 100",
    )?;
    expect_err(
        pat.conn
            .request::<ListMessages>(ListMessagesParams {
                channel_id,
                before: None,
                limit: Some(0),
            })
            .await,
        ErrorCode::BadRequest,
    )?;
    expect_err(
        pat.conn
            .request::<ListMessages>(ListMessagesParams {
                channel_id,
                before: Some("garbage".into()),
                limit: None,
            })
            .await,
        ErrorCode::BadRequest,
    )?;
    Ok(())
}

pub async fn reactions_with_custom_emoji(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let mut olive = user(&auth, OWNER, &env.owner).await?;
    let mut rex = user(&auth, "rex", &env.owner).await?;
    let channel_id = channel(&olive, "reactions", false).await?;

    let image = auth
        .upload(&olive.tokens.token, "party.png", sample(64))
        .await?;
    let emoji = olive
        .conn
        .request::<CreateEmoji>(CreateEmojiParams {
            file_id: image.id,
            name: "party".into(),
        })
        .await?;
    let seen = wait_for(&mut rex.events, |e| match e {
        Event::EmojiCreated(e) => Some(e.clone()),
        _ => None,
    })
    .await?;
    ensure(seen == emoji, "rex receives the new emoji")?;
    expect_err(
        rex.conn
            .request::<CreateEmoji>(CreateEmojiParams {
                file_id: "x".into(),
                name: "nope".into(),
            })
            .await,
        ErrorCode::Forbidden,
    )?;
    let again = auth.upload(&olive.tokens.token, "p.png", sample(8)).await?;
    expect_err(
        olive
            .conn
            .request::<CreateEmoji>(CreateEmojiParams {
                file_id: again.id,
                name: "party".into(),
            })
            .await,
        ErrorCode::Conflict,
    )?;
    let fresh = user(&auth, "rex", &env.owner).await?;
    ensure(
        fresh.ready.emojis.iter().any(|e| e.id == emoji.id),
        "ready lists the emoji",
    )?;

    let token = format!("<:party:{}>", emoji.id);
    let message = send(&olive.conn, channel_id, &format!("let's {token}")).await?;
    rex.conn
        .request::<ToggleReaction>(ToggleReactionParams {
            message_id: message.id,
            emoji: "👍".into(),
        })
        .await?;
    let updated_message = rex
        .conn
        .request::<ToggleReaction>(ToggleReactionParams {
            message_id: message.id,
            emoji: token.clone(),
        })
        .await?;
    let reactions: Vec<&str> = updated_message
        .reactions
        .iter()
        .map(|r| r.emoji.as_str())
        .collect();
    ensure(
        reactions == ["👍", token.as_str()],
        format!("both reactions: {reactions:?}"),
    )?;
    let seen = wait_for(&mut olive.events, |e| match e {
        Event::MessageUpdated(m) if m.id == message.id && m.reactions.len() == 2 => Some(m.clone()),
        _ => None,
    })
    .await?;
    ensure(seen == updated_message, "olive sees both reactions live")?;
    let after = rex
        .conn
        .request::<ToggleReaction>(ToggleReactionParams {
            message_id: message.id,
            emoji: "👍".into(),
        })
        .await?;
    ensure(
        after.reactions.len() == 1 && after.reactions[0].emoji == token,
        "toggling again removes the thumbs up",
    )?;
    expect_err(
        rex.conn
            .request::<ToggleReaction>(ToggleReactionParams {
                message_id: message.id,
                emoji: "notanemoji".into(),
            })
            .await,
        ErrorCode::BadRequest,
    )?;

    // A rename keeps the emoji's id, so messages and reactions follow it.
    olive
        .conn
        .request::<RenameEmoji>(RenameEmojiParams {
            emoji_id: emoji.id,
            name: "party_time".into(),
        })
        .await?;
    let page = rex
        .conn
        .request::<ListMessages>(ListMessagesParams {
            channel_id,
            before: None,
            limit: None,
        })
        .await?;
    let stored = &page.messages[0];
    ensure(
        stored.content == format!("let's {token}")
            && stored.reactions[0].emoji == format!("<:party_time:{}>", emoji.id),
        format!("the reaction follows the rename: {stored:?}"),
    )?;
    // The reaction was stored under the old name; toggling removes it.
    let after = rex
        .conn
        .request::<ToggleReaction>(ToggleReactionParams {
            message_id: message.id,
            emoji: token.clone(),
        })
        .await?;
    ensure(
        after.reactions.is_empty(),
        format!("a reaction from before the rename toggles off: {after:?}"),
    )?;
    rex.conn
        .request::<ToggleReaction>(ToggleReactionParams {
            message_id: message.id,
            emoji: token.clone(),
        })
        .await?;
    let response = http().get(auth.file_url(&emoji.file)).send().await?;
    ensure(
        response.status() == 200
            && response.headers()["cache-control"] == "public, max-age=31536000, immutable",
        format!("the emoji image is public: {}", response.status()),
    )?;

    olive
        .conn
        .request::<DeleteEmoji>(EmojiIdParams { emoji_id: emoji.id })
        .await?;
    wait_for(&mut rex.events, |e| {
        matches!(e, Event::EmojiDeleted(d) if d.id == emoji.id).then_some(())
    })
    .await?;
    let page = rex
        .conn
        .request::<ListMessages>(ListMessagesParams {
            channel_id,
            before: None,
            limit: None,
        })
        .await?;
    // As in v2.8, the reaction keeps the name the emoji had when it was added.
    ensure(
        page.messages[0].reactions[0].emoji == ":party_time:",
        format!(
            "a deleted emoji's reaction keeps its name: {:?}",
            page.messages[0]
        ),
    )?;
    let gone = http().get(auth.file_url(&emoji.file)).send().await?;
    ensure(gone.status() == 404, "the deleted emoji's image is gone")?;
    Ok(())
}

pub async fn read_state(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let olive = user(&auth, OWNER, &env.owner).await?;
    let mut rita = user(&auth, "rita", &env.owner).await?;
    let rita_id = rita.ready.me.id;

    // A new channel arrives with its read state.
    let channel_id = channel(&olive, "unread", false).await?;
    let before = collect_until(
        &mut rita.events,
        |e| matches!(e, Event::ChannelReadState(r) if r.channel_id == channel_id),
    )
    .await?;
    ensure(
        before
            .iter()
            .any(|e| matches!(e, Event::ChannelCreated(c) if c.id == channel_id)),
        "channel.created comes before its read state",
    )?;

    let mut tokens = rita.tokens.clone();
    let client = Client::connect(auth.clone(), &mut tokens).await?;
    let mut client_events = client.events();
    let mut ids = Vec::new();
    for i in 0..3 {
        ids.push(
            send(&olive.conn, channel_id, &format!("unread {i}"))
                .await?
                .id,
        );
    }
    // Apps on `Client` hear messages through `events()`, after the state
    // has counted them.
    let first = loop {
        if let Event::MessageCreated(m) = client_events.recv().await? {
            break m;
        }
    };
    ensure(
        first.content == "unread 0",
        "events() passes message.created",
    )?;
    ensure(
        client
            .state()
            .read_states
            .get(&channel_id)
            .is_some_and(|r| r.unread_count >= 1),
        "events() sends after the state applies the event",
    )?;
    // refresh_tokens() renews the pair for HTTP routes such as uploads, and
    // the connection carries on. Replaying `before` here would count as a
    // lost-response retry and supersede the client's new refresh token, so
    // the single-use rule stays covered by register_and_login.
    let before = client.tokens();
    let fresh = client.refresh_tokens().await?;
    ensure(
        fresh != before && client.tokens() == fresh,
        "refresh_tokens() stores the new pair",
    )?;
    auth.upload(&fresh.token, "after-refresh.txt", b"hi".to_vec())
        .await
        .context("uploading with the renewed token")?;
    wait_until(&client, "three unread", |state, _| {
        state.read_states.get(&channel_id).is_some_and(|r| {
            r.unread_count == 3 && r.preview.as_ref().is_some_and(|p| p.content == "unread 2")
        })
    })
    .await?;
    let fresh = user(&auth, "rita", &env.owner).await?;
    let unread = |ready: &Ready| {
        ready
            .read_states
            .iter()
            .find(|r| r.channel_id == channel_id)
            .map(|r| {
                (
                    r.unread_count,
                    r.preview.as_ref().map(|p| p.content.clone()),
                )
            })
    };
    ensure(
        unread(&fresh.ready) == Some((3, Some("unread 2".into()))),
        "ready includes the latest of three unread messages",
    )?;
    for (message_id, remaining, newest) in [(ids[0], 2, ids[2]), (ids[2], 1, ids[1])] {
        olive
            .conn
            .request::<DeleteMessage>(MessageIdParams { message_id })
            .await?;
        wait_until(&client, "unread preview after deletion", |state, _| {
            state.read_states.get(&channel_id).is_some_and(|r| {
                r.unread_count == remaining
                    && r.preview.as_ref().is_some_and(|p| p.message_id == newest)
            })
        })
        .await?;
    }
    let marked = rita
        .conn
        .request::<MarkChannelRead>(MarkReadParams { channel_id })
        .await?;
    ensure(
        marked.unread_count == 0 && marked.preview.is_none(),
        "marking read clears the count and preview",
    )?;
    wait_until(&client, "read on another connection", |state, _| {
        state
            .read_states
            .get(&channel_id)
            .is_some_and(|r| r.unread_count == 0 && r.preview.is_none())
    })
    .await?;
    send(&rita.conn, channel_id, "my own message").await?;
    let fresh = user(&auth, "rita", &env.owner).await?;
    ensure(
        unread(&fresh.ready) == Some((0, None)),
        "the reader's own messages are not unread",
    )?;

    // A private channel with history arrives with its unread count.
    let secret = channel(&olive, "unread-secret", true).await?;
    hidden(&mut rita.events, secret).await?;
    send(&olive.conn, secret, "one").await?;
    send(&olive.conn, secret, "two").await?;
    let hidden = user(&auth, "rita", &env.owner).await?;
    ensure(
        !hidden
            .ready
            .read_states
            .iter()
            .any(|r| r.channel_id == secret),
        "ready omits private previews before a grant",
    )?;
    grant(&olive, secret, rita_id).await?;
    let read_state = wait_for(&mut rita.events, |e| match e {
        Event::ChannelReadState(r) if r.channel_id == secret => Some(r.clone()),
        _ => None,
    })
    .await?;
    ensure(
        read_state.unread_count == 2
            && read_state
                .preview
                .as_ref()
                .is_some_and(|p| p.user_id == olive.ready.me.id && p.content == "two"),
        format!("two unread in the newly visible channel: {read_state:?}"),
    )?;
    Ok(())
}

pub async fn uploads_and_range(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let mut olive = user(&auth, OWNER, &env.owner).await?;
    let uma = user(&auth, "uma", &env.owner).await?;
    let mut ulf = user(&auth, "ulf", &env.owner).await?;
    let channel_id = channel(&olive, "uploads", false).await?;
    let bytes = sample(1000);

    let temp = auth
        .upload(&uma.tokens.token, "notes ü.txt", bytes.clone())
        .await?;
    ensure(
        temp.size == 1000 && temp.original_name == "notes ü.txt" && temp.extension == ".txt",
        format!("temporary file: {temp:?}"),
    )?;
    let message = uma
        .conn
        .request::<SendMessage>(SendMessageParams {
            channel_id,
            content: String::new(),
            files: vec![temp.id.clone()],
        })
        .await?;
    let seen = created(&mut ulf.events, message.id).await?;
    let file = seen.files.first().context("the attachment")?.clone();
    ensure(
        file.access_token.is_none() && file.mime_type == "text/plain",
        "no attachment credentials in events",
    )?;
    // A temporary file is used once.
    expect_err(
        uma.conn
            .request::<SendMessage>(SendMessageParams {
                channel_id,
                content: "again".into(),
                files: vec![temp.id],
            })
            .await,
        ErrorCode::NotFound,
    )?;

    let url = auth.file_url(&file);
    ensure(
        http().get(&url).send().await?.status() == 401,
        "even public channels need a signed-in reader",
    )?;
    let get = || http().get(&url).header("x-token", &ulf.tokens.token);
    let full = get().send().await?;
    ensure(full.status() == 200, format!("GET: {}", full.status()))?;
    let etag = full.headers()["etag"].to_str()?.to_string();
    ensure(
        full.headers()["accept-ranges"] == "bytes"
            && full.headers()["cache-control"] == "private, no-store"
            && full.headers()["content-disposition"]
                .to_str()?
                .contains("filename*=UTF-8''notes%20%C3%BC.txt"),
        format!("full download headers: {:?}", full.headers()),
    )?;
    ensure(full.bytes().await? == bytes, "the full download matches")?;

    let range = |value: &'static str| get().header("range", value).send();
    let part = range("bytes=100-199").await?;
    ensure(
        part.status() == 206 && part.headers()["content-range"] == "bytes 100-199/1000",
        format!("ranged GET: {} {:?}", part.status(), part.headers()),
    )?;
    ensure(
        part.bytes().await? == bytes[100..200],
        "the range has the right bytes",
    )?;
    let tail = range("bytes=-10").await?;
    ensure(
        tail.status() == 206 && tail.bytes().await? == bytes[990..],
        "the suffix range has the last bytes",
    )?;
    let past = range("bytes=2000-").await?;
    ensure(
        past.status() == 416 && past.headers()["content-range"] == "bytes */1000",
        format!("an unsatisfiable range: {}", past.status()),
    )?;
    let cached = get().header("if-none-match", &etag).send().await?;
    ensure(cached.status() == 304, "a matching ETag gets 304")?;
    let head = http()
        .head(&url)
        .header("x-token", &ulf.tokens.token)
        .send()
        .await?;
    ensure(
        head.status() == 200 && head.headers()["content-length"] == "1000",
        "HEAD reports the size",
    )?;

    // Uploads need a valid token and fit the server's limits.
    let refused = http()
        .post(format!("{}/upload", env.url))
        .header("x-file-name", "x.txt")
        .body("x")
        .send()
        .await?;
    ensure(refused.status() == 401, "upload without a token")?;
    // A refusal can leave the body unread, so the server drops the connection
    // and must say so, or a client pools it and sends its token refresh into
    // a dead socket. Then the refresh-and-retry on the same client works.
    ensure(
        refused
            .headers()
            .get("connection")
            .is_some_and(|v| v == "close"),
        "a refused upload closes its connection",
    )?;
    // The server drains a refused body, so a large one gets the 401 rather
    // than a reset, and the client knows to refresh.
    let tokens = login(&auth, "msg-rhea", &test_password()).await?;
    for _ in 0..8 {
        expect_err(
            auth.upload("expired", "big.bin", sample(4 << 20)).await,
            ErrorCode::Unauthorized,
        )?;
    }
    let tokens = auth
        .refresh(&tokens.refresh_token)
        .await
        .context("a refresh after a refused upload on the same client")?;
    auth.upload(&tokens.token, "big.bin", sample(1 << 20))
        .await
        .context("the retried upload")?;
    let set_storage = |p: UpdateStorageParams| olive.conn.request::<UpdateStorageSettings>(p);
    let original: StorageSettings = olive.conn.request::<GetStorageSettings>(Empty {}).await?;
    expect_err(
        uma.conn.request::<GetStorageSettings>(Empty {}).await,
        ErrorCode::Forbidden,
    )?;
    // Manage Settings alone covers storage, as it did in v2.8.
    let role = olive.conn.request::<CreateRole>(Empty {}).await?;
    olive
        .conn
        .request::<UpdateRole>(UpdateRoleParams {
            role_id: role.id,
            name: "settings".into(),
            color: "#3366ff".into(),
            permissions: vec![Permission::ManageSettings],
        })
        .await?;
    olive
        .conn
        .request::<AddUserRole>(UserRoleParams {
            user_id: ulf.ready.me.id,
            role_id: role.id,
        })
        .await?;
    let settings = ulf
        .conn
        .request::<UpdateStorageSettings>(UpdateStorageParams::default())
        .await?;
    ensure(
        settings == original,
        "a Manage Settings role reads and updates storage",
    )?;
    let limits = async {
        set_storage(UpdateStorageParams {
            max_file_size: Some(500),
            ..Default::default()
        })
        .await?;
        expect_err(
            auth.upload(&uma.tokens.token, "big.txt", sample(501)).await,
            ErrorCode::BadRequest,
        )?;
        set_storage(UpdateStorageParams {
            max_file_size: Some(original.max_file_size),
            quota_per_user: Some(1500),
            ..Default::default()
        })
        .await?;
        let second = auth
            .upload(&uma.tokens.token, "second.txt", sample(1000))
            .await?;
        let over = uma
            .conn
            .request::<SendMessage>(SendMessageParams {
                channel_id,
                content: "over quota".into(),
                files: vec![second.id.clone()],
            })
            .await;
        expect_err(over, ErrorCode::Forbidden)?;
        uma.conn
            .request::<DeleteTempFile>(TempFileIdParams { file_id: second.id })
            .await?;
        anyhow::Ok(())
    }
    .await;
    set_storage(UpdateStorageParams {
        max_file_size: Some(original.max_file_size),
        quota_per_user: Some(original.quota_per_user),
        ..Default::default()
    })
    .await?;
    limits?;

    // Removing the only attachment of a message without text deletes it.
    expect_err(
        ulf.conn
            .request::<DeleteAttachment>(FileIdParams { file_id: file.id })
            .await,
        ErrorCode::Forbidden,
    )?;
    uma.conn
        .request::<DeleteAttachment>(FileIdParams { file_id: file.id })
        .await?;
    wait_for(&mut ulf.events, |e| {
        matches!(e, Event::MessageDeleted(d) if d.id == message.id).then_some(())
    })
    .await?;
    let gone = http().get(&url).send().await?;
    ensure(gone.status() == 404, "a deleted attachment is gone")?;

    // Over the server quota with delete-oldest, the oldest attachments go
    // first and other stored files stay. Earlier scenarios leave a few small
    // files, so the attachments here are large next to them.
    let size = 100_000;
    let avatar = auth
        .upload(&uma.tokens.token, "face.png", sample(200))
        .await?;
    let avatar = uma
        .conn
        .request::<SetAvatar>(SetImageParams {
            file_id: Some(avatar.id),
        })
        .await?
        .avatar
        .context("an avatar")?;
    let secret = channel(&olive, "private-uploads", true).await?;
    hidden(&mut ulf.events, secret).await?;
    grant(&olive, secret, uma.ready.me.id).await?;
    let overflow = async {
        set_storage(UpdateStorageParams {
            quota: Some(250_000),
            overflow_action: Some(StorageOverflowAction::DeleteOldFiles),
            ..Default::default()
        })
        .await?;
        let upload = |name, size| auth.upload(&uma.tokens.token, name, sample(size));
        let first = uma
            .conn
            .request::<SendMessage>(SendMessageParams {
                channel_id: secret,
                content: String::new(),
                files: vec![upload("first.bin", size).await?.id],
            })
            .await?;
        let second = uma
            .conn
            .request::<SendMessage>(SendMessageParams {
                channel_id: secret,
                content: "keep the caption".into(),
                files: vec![
                    upload("second.bin", size).await?.id,
                    upload("keep.bin", 200).await?.id,
                ],
            })
            .await?;
        attach_sized(&auth, &uma, channel_id, "third.bin", size).await?;
        wait_for(&mut olive.events, |e| {
            matches!(e, Event::MessageDeleted(d) if d.id == first.id && d.channel_id == secret)
                .then_some(())
        })
        .await?;
        let status = |file: &FileRef| {
            http()
                .get(auth.file_url(file))
                .header("x-token", &uma.tokens.token)
                .send()
        };
        ensure(
            status(&first.files[0]).await?.status() == 404,
            "the oldest attachment was deleted to make room",
        )?;
        ensure(
            status(&second.files[0]).await?.status() == 200,
            "the newer attachment stays",
        )?;
        ensure(
            status(&avatar).await?.status() == 200,
            "the avatar is not deleted for room",
        )?;

        // Lowering the quota leaves the server over capacity. Text must still
        // work under either policy, without triggering a single eviction.
        for policy in [
            StorageOverflowAction::Prevent,
            StorageOverflowAction::DeleteOldFiles,
        ] {
            let before = set_storage(UpdateStorageParams {
                quota: Some(150_000),
                overflow_action: Some(policy),
                ..Default::default()
            })
            .await?;
            send(&uma.conn, channel_id, "just text").await?;
            let after = olive.conn.request::<GetStorageSettings>(Empty {}).await?;
            ensure(
                before.used_bytes == after.used_bytes
                    && status(&second.files[0]).await?.status() == 200,
                "text alone leaves attachments intact",
            )?;
        }
        // A profile upload by a non-viewer can evict a private attachment.
        let banner = auth
            .upload(&ulf.tokens.token, "wide.png", sample(100))
            .await?;
        ulf.conn
            .request::<SetBanner>(SetImageParams {
                file_id: Some(banner.id),
            })
            .await?;
        let kept = updated(&mut olive.events, second.id).await?;
        ensure(
            kept.content == second.content && kept.files == second.files[1..],
            "viewers see the surviving text and attachment",
        )?;
        let history = uma
            .conn
            .request::<ListMessages>(ListMessagesParams {
                channel_id: secret,
                before: None,
                limit: None,
            })
            .await?;
        ensure(
            history.messages == [kept],
            "no empty post remains in history",
        )?;
        let barrier = send(&olive.conn, channel_id, "after eviction").await?;
        let events = collect_until(
            &mut ulf.events,
            |e| matches!(e, Event::MessageCreated(m) if m.id == barrier.id),
        )
        .await?;
        ensure(
            !events.iter().any(|e| about(e, secret)),
            "private eviction events stay private",
        )?;
        anyhow::Ok(())
    }
    .await;
    set_storage(UpdateStorageParams {
        quota: Some(original.quota),
        overflow_action: Some(original.overflow_action),
        ..Default::default()
    })
    .await?;
    overflow?;
    Ok(())
}

/// Sends a message with one attachment and returns the attachment.
async fn attach(auth: &Auth, sender: &User, channel_id: i64, name: &str) -> Result<FileRef> {
    attach_sized(auth, sender, channel_id, name, 300).await
}

async fn attach_sized(
    auth: &Auth,
    sender: &User,
    channel_id: i64,
    name: &str,
    size: usize,
) -> Result<FileRef> {
    let temp = auth
        .upload(&sender.tokens.token, name, sample(size))
        .await?;
    let message = sender
        .conn
        .request::<SendMessage>(SendMessageParams {
            channel_id,
            content: "see attached".into(),
            files: vec![temp.id],
        })
        .await?;
    message.files.into_iter().next().context("no attachment")
}

pub async fn attachment_access(env: &Env) -> Result<()> {
    use ripcord_client::protocol::http::{LoginMode, LoginResponse};

    let auth = Auth::new(&env.url);
    let olive = user(&auth, OWNER, &env.owner).await?;
    let invite = olive
        .conn
        .request::<CreateInvite>(CreateInviteParams::default())
        .await?;
    olive
        .conn
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            allow_new_users: Some(false),
            ..Default::default()
        })
        .await?;
    let mut register = crate::support::login_request("msg-reader", &password_for("msg-reader"));
    register.mode = Some(LoginMode::Register);
    register.invite = Some(invite.code);
    let registration = auth.login(&register).await;
    ripcord_e2e::setup::open(&auth, &env.owner).await?;
    let LoginResponse::Ok(mut first) = registration? else {
        bail!("unexpected challenge registering the invited reader");
    };
    let phone = Client::connect(auth.clone(), &mut first).await?;
    let mut pia = user(&auth, "reader", &env.owner).await?;
    let mut sam = user(&auth, "listener", &env.owner).await?;
    let secret = channel(&olive, "recordings", true).await?;
    grant(&olive, secret, pia.ready.me.id).await?;
    let audio = include_bytes!("../../../assets/sounds/message1.mp3");
    let temp = auth
        .upload(&pia.tokens.token, "sound.mp3", audio.to_vec())
        .await?;
    let post = pia
        .conn
        .request::<SendMessage>(SendMessageParams {
            channel_id: secret,
            content: String::new(),
            files: vec![temp.id],
        })
        .await?;
    let file = post.files.first().context("audio attachment")?;
    let image = attach(&auth, &pia, secret, "thumbnail.png").await?;
    let url = auth.file_url(file);
    ensure(
        !url.contains('?') && file.access_token.is_none(),
        "no bearer link",
    )?;
    let legacy = pia
        .conn
        .request::<RefreshFileAccessTokens>(RefreshAccessTokensParams {
            file_ids: vec![file.id],
        })
        .await?;
    ensure(legacy.is_empty(), "legacy refresh issues no credentials")?;
    for request in [
        http().get(&url),
        http().head(&url),
        http().get(&url).header("range", "bytes=1-2"),
        http().get(format!("{url}?accessToken=obsolete")),
    ] {
        ensure(
            request.send().await?.status() == 401,
            "copied link alone was accepted",
        )?;
    }
    let other = Client::connect(auth.clone(), &mut sam.tokens).await?;
    ensure(
        other.download(&url).await.is_err(),
        "outsider read the file",
    )?;
    grant(&olive, secret, sam.ready.me.id).await?;
    let reader = Client::connect(auth.clone(), &mut pia.tokens).await?;
    reader.set_tokens(Tokens {
        token: "expired".into(),
        ..reader.tokens()
    });
    // A gallery can start several reads with the same expired credentials.
    // The first replacement seen by the session store must also be the last.
    let mut changes = reader.subscribe();
    let first_refresh = async {
        while reader.tokens().refresh_token == pia.tokens.refresh_token {
            changes.changed().await?;
        }
        anyhow::Ok(reader.tokens())
    };
    let image_url = auth.file_url(&image);
    let (refreshed, start, middle, thumbnail) = tokio::try_join!(
        first_refresh,
        async { anyhow::Ok(reader.read_attachment_range(file, 0, 512).await?) },
        async { anyhow::Ok(reader.read_attachment_range(file, 1024, 128).await?) },
        async { anyhow::Ok(reader.download(&image_url).await?.bytes().await?) },
    )?;
    ensure(
        start == audio[..512] && middle == audio[1024..1152] && thumbnail == sample(300),
        "concurrent playback and image reads after refresh",
    )?;
    let current = reader.tokens();
    ensure(
        current == refreshed,
        "concurrent attachment reads rotated the same session more than once",
    )?;
    let head = http()
        .head(&url)
        .header("x-token", &current.token)
        .send()
        .await?;
    ensure(head.status() == 200, "authorized HEAD")?;
    let etag = head.headers()["etag"].clone();
    ensure(
        other.read_attachment_range(file, 0, 100).await? == audio[..100],
        "second listener started",
    )?;

    olive
        .conn
        .request::<DeleteChannelOverride>(ChannelOverrideSubject {
            channel_id: secret,
            role_id: None,
            user_id: Some(pia.ready.me.id),
        })
        .await?;
    for request in [
        http().get(&url),
        http().head(&url),
        http().get(&url).header("if-none-match", etag),
        http().get(&url).header("range", "bytes=3000-"),
        http().get(&url).header("range", "bytes=9999999-"),
        http().get(auth.file_url(&image)),
    ] {
        ensure(
            request
                .header("x-token", &current.token)
                .send()
                .await?
                .status()
                == 403,
            "lost visibility must beat ranges, metadata and cache validation",
        )?;
    }
    let mut saved = current.clone();
    let reconnected = Client::connect(auth.clone(), &mut saved).await?;
    for device in [&reader, &reconnected, &phone] {
        expect_err(
            device
                .request::<ListMessages>(ListMessagesParams {
                    channel_id: secret,
                    before: None,
                    limit: None,
                })
                .await,
            ErrorCode::Forbidden,
        )?;
        ensure(
            device.download(&url).await.is_err()
                && device.read_attachment_range(file, 3000, 512).await.is_err(),
            "saved link or seek succeeded after removal",
        )?;
    }
    ensure(
        reader.tokens() == current && reconnected.tokens() == current && phone.tokens() == first,
        "403 spent a refresh token",
    )?;
    ensure(
        other.read_attachment_range(file, 3000, 512).await? == audio[3000..3512],
        "unaffected listener seeks",
    )?;
    ensure(
        other.download(&url).await?.bytes().await? == audio.as_slice(),
        "unaffected listener downloads",
    )?;

    let denied = |token: &str| {
        let read = http().get(&url).header("x-token", token);
        let write = http()
            .post(format!("{}/upload", env.url))
            .header("x-token", token)
            .header("x-file-name", "note.txt")
            .body("no");
        async move {
            anyhow::Ok((
                read.send().await?.status().as_u16(),
                write.send().await?.status().as_u16(),
            ))
        }
    };
    // Restore channel access so only session revocation can stop these reads.
    grant(&olive, secret, pia.ready.me.id).await?;
    for device in [&reader, &phone] {
        ensure(
            device.read_attachment_range(file, 0, 512).await? == audio[..512],
            "restored access on both devices",
        )?;
    }
    phone.request::<SignOutEverywhere>(Empty {}).await?;
    for tokens in [&first, &current] {
        ensure(
            denied(&tokens.token).await? == (401, 401),
            "global sign-out left file access active",
        )?;
        expect_err(
            auth.refresh(&tokens.refresh_token).await,
            ErrorCode::Unauthorized,
        )?;
    }
    ensure(
        other.read_attachment_range(file, 3000, 512).await? == audio[3000..3512],
        "global sign-out affected another listener",
    )?;
    let temporary = test_password();
    olive
        .conn
        .request::<ResetUserPassword>(ResetPasswordParams {
            target: OwnerResetParams {
                user_id: sam.ready.me.id,
                owner_password: password_for(OWNER),
                owner_code: String::new(),
            },
            new_password: temporary.clone(),
        })
        .await?;
    ensure(
        denied(&sam.tokens.token).await? == (401, 401),
        "old token version still works",
    )?;
    let locked = login(&auth, "msg-listener", &temporary).await?;
    ensure(
        denied(&locked.token).await? == (403, 403),
        "forced password change bypass",
    )?;
    let fresh = login(&auth, "msg-reader", &register.password).await?;
    olive
        .conn
        .request::<BanUser>(ModerateUserParams {
            user_id: pia.ready.me.id,
            reason: None,
        })
        .await?;
    ensure(
        matches!(denied(&fresh.token).await?, (401, 401) | (403, 403)),
        "banned account retained file access",
    )?;
    Ok(())
}

/// Whether the event is about anything in the channel.
fn about(event: &Event, channel_id: i64) -> bool {
    match event {
        Event::MessageCreated(m) | Event::MessageUpdated(m) => m.channel_id == channel_id,
        Event::MessageDeleted(d) => d.channel_id == channel_id,
        Event::MessageTyping(t) => t.channel_id == channel_id,
        Event::ChannelReadState(r) => r.channel_id == channel_id,
        Event::DirectHistoryChanged(d) => d.channel_id == channel_id,
        Event::DirectUpdated(d) => d.id == channel_id,
        Event::ChannelFileAccess(f) => f.channel_id == channel_id,
        Event::ChannelCreated(c) | Event::ChannelUpdated(c) => c.id == channel_id,
        Event::ChannelDeleted(d) => d.id == channel_id,
        _ => false,
    }
}

pub async fn private_channel_isolation(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let olive = user(&auth, OWNER, &env.owner).await?;
    let pia = user(&auth, "pia", &env.owner).await?;
    let mut oscar = user(&auth, "oscar", &env.owner).await?;
    let public = channel(&olive, "isolation-public", false).await?;
    let secret = channel(&olive, "isolation-secret", true).await?;
    hidden(&mut oscar.events, secret).await?;
    grant(&olive, secret, pia.ready.me.id).await?;

    let message = send(&pia.conn, secret, "only for us").await?;
    pia.conn
        .request::<SignalTyping>(TypingParams { channel_id: secret })
        .await?;
    pia.conn
        .request::<EditMessage>(EditMessageParams {
            message_id: message.id,
            content: "still only for us".into(),
        })
        .await?;
    pia.conn
        .request::<ToggleReaction>(ToggleReactionParams {
            message_id: message.id,
            emoji: "🎉".into(),
        })
        .await?;
    attach(&auth, &pia, secret, "hidden.txt").await?;
    olive
        .conn
        .request::<RotateFileAccessToken>(RotateFileAccessParams { channel_id: secret })
        .await?;
    pia.conn
        .request::<DeleteMessage>(MessageIdParams {
            message_id: message.id,
        })
        .await?;

    // Everything above was sent before this, so oscar has it by now if at all.
    let barrier = send(&olive.conn, public, "barrier").await?;
    let before = collect_until(
        &mut oscar.events,
        |e| matches!(e, Event::MessageCreated(m) if m.id == barrier.id),
    )
    .await?;
    if let Some(leak) = before.iter().find(|e| about(e, secret)) {
        bail!("oscar received {leak:?} from a channel he cannot see");
    }
    expect_err(
        oscar
            .conn
            .request::<ListMessages>(ListMessagesParams {
                channel_id: secret,
                before: None,
                limit: None,
            })
            .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        send(&oscar.conn, secret, "let me in").await,
        ErrorCode::Forbidden,
    )?;
    let fresh = user(&auth, "oscar", &env.owner).await?;
    ensure(
        !fresh
            .ready
            .read_states
            .iter()
            .any(|r| r.channel_id == secret),
        "ready has no read state for the hidden channel",
    )?;
    Ok(())
}

pub async fn stored_images(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let olive = user(&auth, OWNER, &env.owner).await?;
    let ida = user(&auth, "ida", &env.owner).await?;
    let mut ivo = user(&auth, "ivo", &env.owner).await?;
    let ida_id = ida.ready.me.id;

    let upload = auth
        .upload(&ida.tokens.token, "me.png", sample(200))
        .await?;
    let me = ida
        .conn
        .request::<SetAvatar>(SetImageParams {
            file_id: Some(upload.id),
        })
        .await?;
    let avatar = me.avatar.clone().context("an avatar")?;
    let seen = wait_for(&mut ivo.events, |e| match e {
        Event::UserUpdated(m) if m.id == ida_id && m.avatar.is_some() => Some(m.clone()),
        _ => None,
    })
    .await?;
    ensure(seen.avatar.as_ref() == Some(&avatar), "ivo sees the avatar")?;
    ensure(
        http().get(auth.file_url(&avatar)).send().await?.status() == 200,
        "the avatar is served",
    )?;
    let banner = auth
        .upload(&ida.tokens.token, "wide.png", sample(200))
        .await?;
    let me = ida
        .conn
        .request::<SetBanner>(SetImageParams {
            file_id: Some(banner.id),
        })
        .await?;
    ensure(me.banner.is_some(), "the banner is set")?;
    let me = ida
        .conn
        .request::<SetAvatar>(SetImageParams::default())
        .await?;
    ensure(me.avatar.is_none(), "the avatar is removed")?;
    ensure(
        http().get(auth.file_url(&avatar)).send().await?.status() == 404,
        "the old avatar is deleted",
    )?;

    let logo = auth
        .upload(&olive.tokens.token, "logo.png", sample(100))
        .await?;
    expect_err(
        ida.conn
            .request::<SetServerLogo>(SetImageParams { file_id: None })
            .await,
        ErrorCode::Forbidden,
    )?;
    let info = olive
        .conn
        .request::<SetServerLogo>(SetImageParams {
            file_id: Some(logo.id),
        })
        .await?;
    ensure(info.logo.is_some(), "the logo is set")?;
    wait_for(&mut ivo.events, |e| {
        matches!(e, Event::ServerUpdated(s) if s.logo == info.logo).then_some(())
    })
    .await?;
    ensure(
        auth.info().await?.logo == info.logo,
        "GET /info reports the logo",
    )?;
    Ok(())
}

pub async fn v28_messages_as_markdown(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.fixture_url);
    let alice = &env.fixture["users"][0];
    let identity = alice["identity"].as_str().unwrap_or_default();
    let password = alice["password"].as_str().unwrap_or_default();
    let (_, conn, ready, _) = connect(&auth, identity, password).await?;
    let id_of = |name: &str| {
        ready
            .channels
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.id)
            .with_context(|| format!("no channel {name}"))
    };
    let chat = id_of("fixture-chat")?;
    let list = |channel_id| {
        conn.request::<ListMessages>(ListMessagesParams {
            channel_id,
            before: None,
            limit: None,
        })
    };
    let contents: Vec<String> = list(chat)
        .await?
        .messages
        .into_iter()
        .map(|m| m.content)
        .collect();
    ensure(
        contents == ["Bob was here", "Hello from **v2.8**"],
        format!("v2.8 HTML served as Markdown: {contents:?}"),
    )?;
    let welcome = list(id_of("General Text")?).await?.messages;
    ensure(
        welcome.last().map(|m| m.content.as_str()) == Some("Welcome to ripcord!"),
        format!("the seeded welcome: {welcome:?}"),
    )?;
    // alice wrote one of the two, so bob's counts as unread.
    let unread = ready
        .read_states
        .iter()
        .find(|r| r.channel_id == chat)
        .map(|r| r.unread_count);
    ensure(unread == Some(1), format!("v2.8 unread count: {unread:?}"))?;

    let sent = send(&conn, chat, "now in *Markdown*").await?;
    let newest = list(chat).await?.messages.into_iter().next();
    ensure(
        newest.is_some_and(|m| m.id == sent.id && m.content == "now in *Markdown*"),
        "new rows are stored and served as Markdown",
    )?;
    Ok(())
}
