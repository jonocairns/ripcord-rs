//! Scenarios for s1: channel and role administration, private channel
//! visibility across clients, profile and presence, the Owner bypass, and
//! moderation. They reuse the fixture Owner's session.

use anyhow::{Result, bail};
use ripcord_client::{
    Auth, Connection, Events,
    protocol::{
        Channel, ChannelKind, ChannelPermission, Empty, ErrorCode, Event, OWNER_ROLE_ID,
        Permission, PresenceStatus, Role, can_use_channel, close,
        http::{LoginRequest, LoginResponse, Verify2faRequest},
        methods::*,
    },
};

use crate::{
    Env,
    support::{
        collect_until, connect, ensure, expect_err, fresh_totp_code, login, login_request,
        password_for, test_password, wait_closed, wait_for,
    },
};

/// Whether the event tells its receiver anything about the channel.
fn mentions(event: &Event, channel_id: i64) -> bool {
    match event {
        Event::ChannelCreated(c) | Event::ChannelUpdated(c) => c.id == channel_id,
        Event::ChannelDeleted(d) => d.id == channel_id,
        Event::ChannelPermissions(p) => p.channels.iter().any(|a| a.channel_id == channel_id),
        _ => false,
    }
}

async fn created(events: &mut Events, channel_id: i64) -> Result<Channel> {
    wait_for(events, |e| match e {
        Event::ChannelCreated(c) if c.id == channel_id => Some(c.clone()),
        _ => None,
    })
    .await
}

async fn deleted(events: &mut Events, channel_id: i64) -> Result<()> {
    wait_for(events, |e| match e {
        Event::ChannelDeleted(d) if d.id == channel_id => Some(()),
        _ => None,
    })
    .await
}

/// Renames a public category to `tag`, which every user receives, and checks
/// that none of `observers` got anything about `hidden` before it.
async fn barrier(
    owner: &Connection,
    category_id: i64,
    tag: &str,
    hidden: i64,
    observers: &mut [(&str, &mut Events)],
) -> Result<()> {
    owner
        .request::<UpdateCategory>(UpdateCategoryParams {
            category_id,
            name: tag.into(),
        })
        .await?;
    for (name, events) in observers.iter_mut() {
        let before = collect_until(
            events,
            |e| matches!(e, Event::CategoryUpdated(c) if c.name == tag),
        )
        .await?;
        if let Some(leak) = before.iter().find(|e| mentions(e, hidden)) {
            bail!("{name} received {leak:?} about a channel they cannot see");
        }
    }
    Ok(())
}

async fn new_role(owner: &Connection, name: &str, permissions: Vec<Permission>) -> Result<Role> {
    let role = owner.request::<CreateRole>(Empty {}).await?;
    Ok(owner
        .request::<UpdateRole>(UpdateRoleParams {
            role_id: role.id,
            name: name.into(),
            color: "#3366ff".into(),
            permissions,
        })
        .await?)
}

pub async fn channel_and_role_admin(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (olive, olive_ready, _olive_events) = auth.connect(&env.owner.token).await?;
    let (_, ada, ada_ready, mut ada_events) = connect(&auth, "ada", &test_password()).await?;
    let ada_id = ada_ready.me.id;

    expect_err(
        ada.request::<CreateCategory>(CreateCategoryParams {
            name: "nope".into(),
        })
        .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        ada.request::<CreateRole>(Empty {}).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        ada.request::<ListInvites>(Empty {}).await,
        ErrorCode::Forbidden,
    )?;

    // Categories and channels.
    let category = olive
        .request::<CreateCategory>(CreateCategoryParams {
            name: "Admin E2E".into(),
        })
        .await?;
    wait_for(&mut ada_events, |e| {
        matches!(e, Event::CategoryCreated(c) if c.id == category.id).then_some(())
    })
    .await?;
    let new_channel = |kind, name: &str| CreateChannelParams {
        kind,
        name: name.into(),
        category_id: category.id,
    };
    let text = olive
        .request::<CreateChannel>(new_channel(ChannelKind::Text, "e2e-text"))
        .await?;
    let voice = olive
        .request::<CreateChannel>(new_channel(ChannelKind::Voice, "e2e-voice"))
        .await?;
    ensure(
        text.position == 0 && voice.position == 1 && !text.private,
        format!("new channels go last and start public: {text:?} {voice:?}"),
    )?;
    created(&mut ada_events, text.id).await?;
    created(&mut ada_events, voice.id).await?;

    olive
        .request::<UpdateChannel>(UpdateChannelParams {
            channel_id: text.id,
            name: Some("e2e-renamed".into()),
            topic: Some("A topic".into()),
            ..Default::default()
        })
        .await?;
    wait_for(&mut ada_events, |e| match e {
        Event::ChannelUpdated(c)
            if c.id == text.id
                && c.name == "e2e-renamed"
                && c.topic.as_deref() == Some("A topic") =>
        {
            Some(())
        }
        _ => None,
    })
    .await?;
    let voice = olive
        .request::<UpdateChannel>(UpdateChannelParams {
            channel_id: voice.id,
            voice_bitrate: Some(64_000),
            voice_dtx: Some(true),
            ..Default::default()
        })
        .await?;
    ensure(
        voice.voice_bitrate == 64_000 && voice.voice_dtx,
        format!("voice settings: {voice:?}"),
    )?;
    expect_err(
        olive
            .request::<UpdateChannel>(UpdateChannelParams {
                channel_id: voice.id,
                voice_bitrate: Some(12_345),
                ..Default::default()
            })
            .await,
        ErrorCode::BadRequest,
    )?;
    olive
        .request::<ReorderChannels>(ReorderChannelsParams {
            category_id: category.id,
            channel_ids: vec![voice.id, text.id],
        })
        .await?;
    wait_for(&mut ada_events, |e| {
        matches!(e, Event::ChannelUpdated(c) if c.id == text.id && c.position == 2).then_some(())
    })
    .await?;

    let mut order: Vec<i64> = olive_ready.categories.iter().map(|c| c.id).collect();
    order.insert(0, category.id);
    olive
        .request::<ReorderCategories>(ReorderCategoriesParams {
            category_ids: order,
        })
        .await?;
    wait_for(&mut ada_events, |e| {
        matches!(e, Event::CategoryUpdated(c) if c.id == category.id && c.position == 1)
            .then_some(())
    })
    .await?;

    // Roles and assignment.
    let helpers = new_role(&olive, "Helpers", vec![Permission::ManageInvites]).await?;
    wait_for(&mut ada_events, |e| {
        matches!(e, Event::RoleUpdated(r) if r.id == helpers.id && r.name == "Helpers")
            .then_some(())
    })
    .await?;
    expect_err(
        olive
            .request::<UpdateRole>(UpdateRoleParams {
                role_id: helpers.id,
                name: "Helpers".into(),
                color: "blue".into(),
                permissions: vec![],
            })
            .await,
        ErrorCode::BadRequest,
    )?;
    let add_ada = |role_id| UserRoleParams {
        user_id: ada_id,
        role_id,
    };
    olive.request::<AddUserRole>(add_ada(helpers.id)).await?;
    wait_for(&mut ada_events, |e| match e {
        Event::UserUpdated(m) if m.id == ada_id && m.role_ids.contains(&helpers.id) => Some(()),
        _ => None,
    })
    .await?;
    expect_err(
        olive.request::<AddUserRole>(add_ada(helpers.id)).await,
        ErrorCode::Conflict,
    )?;

    // Invites: the role's permission applies at once.
    let invite = ada
        .request::<CreateInvite>(CreateInviteParams {
            code: Some("e2e-admin".into()),
            ..Default::default()
        })
        .await?;
    let listed = ada.request::<ListInvites>(Empty {}).await?;
    ensure(
        listed.iter().any(|i| i.code == "e2e-admin"),
        "the new invite is listed",
    )?;
    let delete_invite = InviteIdParams {
        invite_id: invite.id,
    };
    ada.request::<DeleteInvite>(delete_invite).await?;
    expect_err(
        ada.request::<DeleteInvite>(delete_invite).await,
        ErrorCode::NotFound,
    )?;
    ensure(
        !ada.request::<ListInvites>(Empty {})
            .await?
            .iter()
            .any(|i| i.id == invite.id),
        "the deleted invite is gone",
    )?;

    // A MANAGE_ROLES holder can rename a role but not grant what they lack.
    let both = vec![Permission::ManageInvites, Permission::ManageRoles];
    olive
        .request::<UpdateRole>(UpdateRoleParams {
            role_id: helpers.id,
            name: "Helpers".into(),
            color: "#3366ff".into(),
            permissions: both.clone(),
        })
        .await?;
    let update_helpers = |name: &str, permissions: Vec<Permission>| UpdateRoleParams {
        role_id: helpers.id,
        name: name.into(),
        color: "#3366ff".into(),
        permissions,
    };
    expect_err(
        ada.request::<UpdateRole>(update_helpers(
            "Helpers",
            vec![
                Permission::ManageInvites,
                Permission::ManageRoles,
                Permission::ManageUsers,
            ],
        ))
        .await,
        ErrorCode::Forbidden,
    )?;
    ada.request::<UpdateRole>(update_helpers("Helping hands", both))
        .await?;
    let settings_role = new_role(&olive, "Settings", vec![Permission::ManageSettings]).await?;
    expect_err(
        ada.request::<SetDefaultRole>(RoleIdParams {
            role_id: settings_role.id,
        })
        .await,
        ErrorCode::Forbidden,
    )?;

    // Persistent and default roles stay.
    let member_role = olive_ready
        .roles
        .iter()
        .find(|r| r.is_default)
        .map(|r| r.id)
        .unwrap_or(2);
    for role_id in [OWNER_ROLE_ID, member_role] {
        expect_err(
            olive.request::<DeleteRole>(RoleIdParams { role_id }).await,
            ErrorCode::Forbidden,
        )?;
    }
    olive
        .request::<SetDefaultRole>(RoleIdParams {
            role_id: helpers.id,
        })
        .await?;
    wait_for(&mut ada_events, |e| {
        matches!(e, Event::RoleUpdated(r) if r.id == helpers.id && r.is_default).then_some(())
    })
    .await?;
    expect_err(
        olive
            .request::<DeleteRole>(RoleIdParams {
                role_id: helpers.id,
            })
            .await,
        ErrorCode::Forbidden,
    )?;
    olive
        .request::<SetDefaultRole>(RoleIdParams {
            role_id: member_role,
        })
        .await?;

    // Deleting a role takes it off its members.
    olive
        .request::<DeleteRole>(RoleIdParams {
            role_id: helpers.id,
        })
        .await?;
    wait_for(&mut ada_events, |e| {
        matches!(e, Event::RoleDeleted(d) if d.id == helpers.id).then_some(())
    })
    .await?;
    wait_for(&mut ada_events, |e| match e {
        Event::UserUpdated(m) if m.id == ada_id && !m.role_ids.contains(&helpers.id) => Some(()),
        _ => None,
    })
    .await?;
    expect_err(
        ada.request::<ListInvites>(Empty {}).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        olive.request::<RemoveUserRole>(add_ada(helpers.id)).await,
        ErrorCode::NotFound,
    )?;
    olive
        .request::<DeleteRole>(RoleIdParams {
            role_id: settings_role.id,
        })
        .await?;

    // Deleting a channel, then a category with its channels.
    olive
        .request::<DeleteChannel>(ChannelIdParams {
            channel_id: voice.id,
        })
        .await?;
    deleted(&mut ada_events, voice.id).await?;
    olive
        .request::<DeleteCategory>(CategoryIdParams {
            category_id: category.id,
        })
        .await?;
    let before = collect_until(
        &mut ada_events,
        |e| matches!(e, Event::CategoryDeleted(d) if d.id == category.id),
    )
    .await?;
    ensure(
        before
            .iter()
            .any(|e| matches!(e, Event::ChannelDeleted(d) if d.id == text.id)),
        "the category's channel is deleted before the category",
    )?;
    Ok(())
}

pub async fn private_channel_visibility(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (olive, _, mut olive_events) = auth.connect(&env.owner.token).await?;
    let (pia_tokens, _pia, pia_ready, mut pia_events) =
        connect(&auth, "pia", &test_password()).await?;
    let (quinn_tokens, _quinn, quinn_ready, mut quinn_events) =
        connect(&auth, "quinn", &test_password()).await?;
    let (_, _ned, _, mut ned_events) = connect(&auth, "ned", &test_password()).await?;
    let (pia_id, quinn_id) = (pia_ready.me.id, quinn_ready.me.id);

    let category = olive
        .request::<CreateCategory>(CreateCategoryParams {
            name: "Private E2E".into(),
        })
        .await?;
    let secret = olive
        .request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Text,
            name: "secret".into(),
            category_id: category.id,
        })
        .await?;
    for events in [&mut pia_events, &mut quinn_events, &mut ned_events] {
        created(events, secret.id).await?;
    }

    // Turning it private withdraws it from members, not from the Owner.
    olive
        .request::<UpdateChannel>(UpdateChannelParams {
            channel_id: secret.id,
            private: Some(true),
            ..Default::default()
        })
        .await?;
    for events in [&mut pia_events, &mut quinn_events, &mut ned_events] {
        deleted(events, secret.id).await?;
    }
    wait_for(&mut olive_events, |e| {
        matches!(e, Event::ChannelUpdated(c) if c.id == secret.id && c.private).then_some(())
    })
    .await?;
    let (_, ready, _) = auth.connect(&quinn_tokens.token).await?;
    ensure(
        !ready.channels.iter().any(|c| c.id == secret.id),
        "a member's ready leaves out the private channel",
    )?;

    // A role override opens it to the role's members only.
    let insiders = new_role(&olive, "Insiders", vec![]).await?;
    let role_subject = ChannelOverrideSubject {
        channel_id: secret.id,
        role_id: Some(insiders.id),
        user_id: None,
    };
    olive
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: role_subject,
            permissions: vec![
                ChannelPermission::ViewChannel,
                ChannelPermission::SendMessages,
            ],
        })
        .await?;
    barrier(
        &olive,
        category.id,
        "barrier 1",
        secret.id,
        &mut [
            ("pia", &mut pia_events),
            ("quinn", &mut quinn_events),
            ("ned", &mut ned_events),
        ],
    )
    .await?;
    let insiders_for = |user_id| UserRoleParams {
        user_id,
        role_id: insiders.id,
    };
    olive.request::<AddUserRole>(insiders_for(pia_id)).await?;
    let before = collect_until(
        &mut pia_events,
        |e| matches!(e, Event::ChannelCreated(c) if c.id == secret.id),
    )
    .await?;
    ensure(
        before.iter().any(|e| match e {
            Event::ChannelPermissions(p) => p.channels.iter().any(|a| {
                a.channel_id == secret.id
                    && a.permissions
                        == [
                            ChannelPermission::ViewChannel,
                            ChannelPermission::SendMessages,
                        ]
            }),
            _ => false,
        }),
        "pia gets her permissions before the channel",
    )?;
    barrier(
        &olive,
        category.id,
        "barrier 2",
        secret.id,
        &mut [("quinn", &mut quinn_events), ("ned", &mut ned_events)],
    )
    .await?;

    // A user override opens it to one user.
    let quinn_subject = ChannelOverrideSubject {
        channel_id: secret.id,
        role_id: None,
        user_id: Some(quinn_id),
    };
    olive
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: quinn_subject,
            permissions: vec![ChannelPermission::ViewChannel],
        })
        .await?;
    created(&mut quinn_events, secret.id).await?;

    // Events about the channel reach its viewers only.
    olive
        .request::<UpdateChannel>(UpdateChannelParams {
            channel_id: secret.id,
            topic: Some("classified".into()),
            ..Default::default()
        })
        .await?;
    for events in [&mut pia_events, &mut quinn_events] {
        wait_for(events, |e| match e {
            Event::ChannelUpdated(c)
                if c.id == secret.id && c.topic.as_deref() == Some("classified") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    }
    barrier(
        &olive,
        category.id,
        "barrier 3",
        secret.id,
        &mut [("ned", &mut ned_events)],
    )
    .await?;
    let overrides = olive
        .request::<GetChannelOverrides>(ChannelIdParams {
            channel_id: secret.id,
        })
        .await?;
    ensure(
        overrides.len() == 2
            && overrides.iter().any(|o| {
                o.user_id == Some(quinn_id) && o.permissions == [ChannelPermission::ViewChannel]
            }),
        format!("the channel's overrides: {overrides:?}"),
    )?;

    // ready agrees, and the shared helper reads it as the server does.
    let (_, ready, _) = auth.connect(&pia_tokens.token).await?;
    let channel = ready.channels.iter().find(|c| c.id == secret.id);
    let Some(channel) = channel else {
        bail!("pia's ready lists the channel her role opens");
    };
    let my_roles = &ready
        .members
        .iter()
        .find(|m| m.id == pia_id)
        .map(|m| m.role_ids.clone())
        .unwrap_or_default();
    ensure(
        can_use_channel(
            my_roles,
            channel,
            &ready.channel_permissions,
            ChannelPermission::SendMessages,
        ) && !can_use_channel(
            my_roles,
            channel,
            &ready.channel_permissions,
            ChannelPermission::Join,
        ),
        format!("pia's channel permissions: {:?}", ready.channel_permissions),
    )?;

    // A user override decides over a role that allows.
    let pia_subject = ChannelOverrideSubject {
        user_id: Some(pia_id),
        ..quinn_subject
    };
    olive
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: pia_subject,
            permissions: vec![],
        })
        .await?;
    deleted(&mut pia_events, secret.id).await?;
    olive.request::<DeleteChannelOverride>(pia_subject).await?;
    created(&mut pia_events, secret.id).await?;

    // Revoking either grant withdraws the channel live.
    olive
        .request::<RemoveUserRole>(insiders_for(pia_id))
        .await?;
    deleted(&mut pia_events, secret.id).await?;
    olive
        .request::<DeleteChannelOverride>(quinn_subject)
        .await?;
    deleted(&mut quinn_events, secret.id).await?;

    // Deleting a role drops its overrides with it.
    olive.request::<AddUserRole>(insiders_for(pia_id)).await?;
    created(&mut pia_events, secret.id).await?;
    olive
        .request::<DeleteRole>(RoleIdParams {
            role_id: insiders.id,
        })
        .await?;
    deleted(&mut pia_events, secret.id).await?;
    barrier(
        &olive,
        category.id,
        "barrier 4",
        secret.id,
        &mut [
            ("pia", &mut pia_events),
            ("quinn", &mut quinn_events),
            ("ned", &mut ned_events),
        ],
    )
    .await?;

    olive
        .request::<DeleteCategory>(CategoryIdParams {
            category_id: category.id,
        })
        .await?;
    Ok(())
}

async fn wait_presence(events: &mut Events, user_id: i64, wanted: PresenceStatus) -> Result<()> {
    wait_for(events, |e| match e {
        Event::UserPresence(p) if p.user_id == user_id && p.status == wanted => Some(()),
        _ => None,
    })
    .await
}

pub async fn profile_and_presence(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_watcher, _, mut watch) = auth.connect(&env.owner.token).await?;
    let (pat_tokens, pat, pat_ready, _pat_events) = connect(&auth, "pat", &test_password()).await?;
    let pat_id = pat_ready.me.id;

    let me = pat
        .request::<UpdateProfile>(UpdateProfileParams {
            name: Some("Pat E2E".into()),
            bio: Some("hello".into()),
            banner_color: Some("#123456".into()),
        })
        .await?;
    ensure(
        me.name == "Pat E2E" && me.bio.as_deref() == Some("hello"),
        format!("profile: {me:?}"),
    )?;
    wait_for(&mut watch, |e| match e {
        Event::UserUpdated(m) if m.id == pat_id && m.banner_color.as_deref() == Some("#123456") => {
            Some(())
        }
        _ => None,
    })
    .await?;
    for bad in [
        UpdateProfileParams {
            banner_color: Some("red".into()),
            ..Default::default()
        },
        UpdateProfileParams {
            name: Some("  ".into()),
            ..Default::default()
        },
    ] {
        expect_err(
            pat.request::<UpdateProfile>(bad).await,
            ErrorCode::BadRequest,
        )?;
    }
    let me = pat
        .request::<UpdateProfile>(UpdateProfileParams {
            bio: Some(String::new()),
            ..Default::default()
        })
        .await?;
    ensure(
        me.bio.is_none() && me.name == "Pat E2E",
        "an empty bio clears it",
    )?;

    let status = |status, auto| SetStatusParams { status, auto };
    let out = pat
        .request::<SetStatus>(status(PresenceStatus::Away, false))
        .await?;
    ensure(out.status == PresenceStatus::Away, "manual away")?;
    wait_presence(&mut watch, pat_id, PresenceStatus::Away).await?;
    pat.request::<SetStatus>(status(PresenceStatus::Online, false))
        .await?;
    wait_presence(&mut watch, pat_id, PresenceStatus::Online).await?;
    expect_err(
        pat.request::<SetStatus>(status(PresenceStatus::Idle, false))
            .await,
        ErrorCode::BadRequest,
    )?;

    // Idle only once every connection reports inactivity.
    let (pat2, _, _pat2_events) = auth.connect(&pat_tokens.token).await?;
    let out = pat
        .request::<SetStatus>(status(PresenceStatus::Away, true))
        .await?;
    ensure(
        out.status == PresenceStatus::Online,
        "one active connection keeps the user online",
    )?;
    let out = pat2
        .request::<SetStatus>(status(PresenceStatus::Away, true))
        .await?;
    ensure(out.status == PresenceStatus::Idle, "every connection idle")?;
    wait_presence(&mut watch, pat_id, PresenceStatus::Idle).await?;
    pat.request::<SetStatus>(status(PresenceStatus::Online, true))
        .await?;
    wait_presence(&mut watch, pat_id, PresenceStatus::Online).await?;

    // A chosen away outlives the connections.
    pat.request::<SetStatus>(status(PresenceStatus::Away, false))
        .await?;
    drop((pat, pat2, _pat_events, _pat2_events));
    wait_presence(&mut watch, pat_id, PresenceStatus::Offline).await?;
    let (pat, ready, _) = auth.connect(&pat_tokens.token).await?;
    let me = ready.members.iter().find(|m| m.id == pat_id);
    ensure(
        me.is_some_and(|m| m.status == PresenceStatus::Away),
        format!("away after reconnecting: {me:?}"),
    )?;
    pat.request::<SetStatus>(status(PresenceStatus::Online, false))
        .await?;
    Ok(())
}

pub async fn owner_bypass(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (olive, olive_ready, _) = auth.connect(&env.owner.token).await?;
    let olive_id = olive_ready.me.id;
    let (_, mona, mona_ready, mut mona_events) = connect(&auth, "mona", &test_password()).await?;
    let mona_id = mona_ready.me.id;

    let mods = new_role(
        &olive,
        "Mods",
        vec![Permission::ManageChannels, Permission::ManageUsers],
    )
    .await?;
    olive
        .request::<AddUserRole>(UserRoleParams {
            user_id: mona_id,
            role_id: mods.id,
        })
        .await?;
    let category = olive
        .request::<CreateCategory>(CreateCategoryParams {
            name: "Owner E2E".into(),
        })
        .await?;
    let vault = olive
        .request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Voice,
            name: "vault".into(),
            category_id: category.id,
        })
        .await?;
    olive
        .request::<UpdateChannel>(UpdateChannelParams {
            channel_id: vault.id,
            private: Some(true),
            ..Default::default()
        })
        .await?;
    deleted(&mut mona_events, vault.id).await?;

    // An override denying the Owner everything changes nothing for them.
    olive
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: ChannelOverrideSubject {
                channel_id: vault.id,
                role_id: None,
                user_id: Some(olive_id),
            },
            permissions: vec![],
        })
        .await?;
    let (_, ready, _) = auth.connect(&env.owner.token).await?;
    let access = ready
        .channel_permissions
        .iter()
        .find(|a| a.channel_id == vault.id);
    ensure(
        ready.channels.iter().any(|c| c.id == vault.id)
            && access.is_some_and(|a| a.permissions == ChannelPermission::ALL),
        format!("the denied Owner still holds the vault: {access:?}"),
    )?;
    olive
        .request::<UpdateChannel>(UpdateChannelParams {
            channel_id: vault.id,
            topic: Some("owners only".into()),
            ..Default::default()
        })
        .await?;

    // MANAGE_CHANNELS alone does not reach a private channel.
    expect_err(
        mona.request::<UpdateChannel>(UpdateChannelParams {
            channel_id: vault.id,
            name: Some("mine".into()),
            ..Default::default()
        })
        .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        mona.request::<DeleteChannel>(ChannelIdParams {
            channel_id: vault.id,
        })
        .await,
        ErrorCode::Forbidden,
    )?;

    // MANAGE_USERS does not reach the Owner or hand out more than it holds.
    let on_olive = ModerateUserParams {
        user_id: olive_id,
        reason: None,
    };
    expect_err(
        mona.request::<KickUser>(on_olive.clone()).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        mona.request::<BanUser>(on_olive).await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        mona.request::<RemoveUserRole>(UserRoleParams {
            user_id: olive_id,
            role_id: OWNER_ROLE_ID,
        })
        .await,
        ErrorCode::Forbidden,
    )?;
    let grant_mona = |role_id| UserRoleParams {
        user_id: mona_id,
        role_id,
    };
    expect_err(
        mona.request::<AddUserRole>(grant_mona(OWNER_ROLE_ID)).await,
        ErrorCode::Forbidden,
    )?;
    let admins = new_role(&olive, "Admins", vec![Permission::ManageSettings]).await?;
    expect_err(
        mona.request::<AddUserRole>(grant_mona(admins.id)).await,
        ErrorCode::Forbidden,
    )?;
    let keys = new_role(&olive, "Vault keys", vec![]).await?;
    olive
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: ChannelOverrideSubject {
                channel_id: vault.id,
                role_id: Some(keys.id),
                user_id: None,
            },
            permissions: vec![ChannelPermission::ViewChannel, ChannelPermission::Join],
        })
        .await?;
    expect_err(
        mona.request::<AddUserRole>(grant_mona(keys.id)).await,
        ErrorCode::Forbidden,
    )?;

    // The Owner role keeps every permission whatever an update sends.
    let owner_role = olive_ready
        .roles
        .iter()
        .find(|r| r.id == OWNER_ROLE_ID)
        .cloned();
    let Some(owner_role) = owner_role else {
        bail!("ready lists the Owner role");
    };
    let updated = olive
        .request::<UpdateRole>(UpdateRoleParams {
            role_id: OWNER_ROLE_ID,
            name: owner_role.name.clone(),
            color: owner_role.color.clone(),
            permissions: vec![],
        })
        .await?;
    ensure(
        updated.permissions.len() == Permission::ALL.len(),
        format!(
            "the Owner role kept its permissions: {:?}",
            updated.permissions
        ),
    )?;

    // What Mona cannot do, the Owner can.
    olive.request::<AddUserRole>(grant_mona(keys.id)).await?;
    created(&mut mona_events, vault.id).await?;
    mona.request::<UpdateChannel>(UpdateChannelParams {
        channel_id: vault.id,
        name: Some("mona-vault".into()),
        ..Default::default()
    })
    .await?;

    olive
        .request::<DeleteCategory>(CategoryIdParams {
            category_id: category.id,
        })
        .await?;
    deleted(&mut mona_events, vault.id).await?;
    for role in [mods, admins, keys] {
        olive
            .request::<DeleteRole>(RoleIdParams { role_id: role.id })
            .await?;
    }
    Ok(())
}

pub async fn moderation(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (olive, olive_ready, mut olive_events) = auth.connect(&env.owner.token).await?;
    let olive_id = olive_ready.me.id;
    olive
        .request::<UpdateProfile>(UpdateProfileParams {
            name: Some("Community Lead".into()),
            ..Default::default()
        })
        .await?;
    let public_owner = format!("Owner Community Lead (#{olive_id})");
    let owner_password = password_for(&olive_ready.me.identity);
    let original = test_password();
    let (uma_tokens, _uma, uma_ready, mut uma_events) = connect(&auth, "uma", &original).await?;
    let uma_id = uma_ready.me.id;
    let target = UserIdParams { user_id: uma_id };

    // Ban and unban.
    olive
        .request::<BanUser>(ModerateUserParams {
            user_id: uma_id,
            reason: Some("timeout".into()),
        })
        .await?;
    ensure(
        wait_closed(&mut uma_events).await?.code == close::BANNED,
        "the ban closes uma",
    )?;
    olive.request::<UnbanUser>(target).await?;
    wait_for(&mut olive_events, |e| match e {
        Event::UserUpdated(m) if m.id == uma_id && !m.banned => Some(()),
        _ => None,
    })
    .await?;
    login(&auth, "uma", &original).await?;

    // MANAGE_USERS is not enough for the Owner-only actions.
    let vic_password = test_password();
    let (_, vic, vic_ready, _) = connect(&auth, "vic", &vic_password).await?;
    let moderators = new_role(&olive, "Moderators", vec![Permission::ManageUsers]).await?;
    olive
        .request::<AddUserRole>(UserRoleParams {
            user_id: vic_ready.me.id,
            role_id: moderators.id,
        })
        .await?;
    vic.request::<UnbanUser>(target).await?;
    let proof = |user_id, password: &str| OwnerResetParams {
        user_id,
        owner_password: password.into(),
        owner_code: String::new(),
    };
    expect_err(
        vic.request::<ResetUserPassword>(ResetPasswordParams {
            target: proof(uma_id, &vic_password),
            new_password: "something-long".into(),
        })
        .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        vic.request::<ResetUserTotp>(proof(uma_id, &vic_password))
            .await,
        ErrorCode::Forbidden,
    )?;
    expect_err(
        vic.request::<DeleteUser>(target).await,
        ErrorCode::Forbidden,
    )?;
    let olive_target = UserIdParams { user_id: olive_id };
    expect_err(
        olive.request::<DeleteUser>(olive_target).await,
        ErrorCode::BadRequest,
    )?;
    expect_err(
        olive
            .request::<ResetUserTotp>(proof(olive_id, &owner_password))
            .await,
        ErrorCode::BadRequest,
    )?;

    // Reset password: sessions end and the new password must be changed.
    let (_uma, _, mut uma_events) = auth.connect(&uma_tokens.token).await?;
    let temporary = test_password();
    let reset = |new_password: &str| ResetPasswordParams {
        target: proof(uma_id, &owner_password),
        new_password: new_password.into(),
    };
    expect_err(
        olive
            .request::<ResetUserPassword>(ResetPasswordParams {
                target: proof(uma_id, "wrong-password"),
                ..reset(&temporary)
            })
            .await,
        ErrorCode::BadRequest,
    )?;
    expect_err(
        olive.request::<ResetUserPassword>(reset("short")).await,
        ErrorCode::BadRequest,
    )?;
    olive
        .request::<ResetUserPassword>(reset(&temporary))
        .await?;
    let closed = wait_closed(&mut uma_events).await?;
    ensure(
        closed.code == close::KICKED
            && closed.reason.starts_with(&public_owner)
            && !closed.reason.contains(&olive_ready.me.identity)
            && closed.reason.contains(" UTC"),
        "reset names the public Owner and timestamp without disclosing their login",
    )?;
    expect_err(
        auth.refresh(&uma_tokens.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    expect_err(
        auth.login(&login_request("uma", &original)).await,
        ErrorCode::Unauthorized,
    )?;
    let (_, uma, ready, mut restricted) = connect(&auth, "uma", &temporary).await?;
    ensure(
        ready.me.must_change_password
            && ready.me.reset_notices == [closed.reason]
            && ready.channels.is_empty(),
        "uma must change her password",
    )?;
    let _other = connect(&auth, "notice-control", &test_password()).await?;
    ensure(
        _other.2.me.reset_notices.is_empty(),
        "reset notice is private",
    )?;
    expect_err(
        uma.request::<TotpStatus>(Empty {}).await,
        ErrorCode::Forbidden,
    )?;
    ensure(
        tokio::time::timeout(std::time::Duration::from_millis(250), restricted.next())
            .await
            .is_err(),
        "restricted connection received events",
    )?;
    expect_err(
        uma.request::<ChangePassword>(ChangePasswordParams {
            current_password: temporary.clone(),
            new_password: temporary.clone(),
        })
        .await,
        ErrorCode::BadRequest,
    )?;
    let chosen = test_password()[..8].to_owned();
    let short = expect_err(
        uma.request::<ChangePassword>(ChangePasswordParams {
            current_password: temporary.clone(),
            new_password: chosen[..7].into(),
        })
        .await,
        ErrorCode::BadRequest,
    )?;
    ensure(
        short.field.as_deref() == Some("newPassword"),
        "a short replacement names the new password field",
    )?;
    let tokens = uma
        .request::<ChangePassword>(ChangePasswordParams {
            current_password: temporary,
            new_password: chosen.clone(),
        })
        .await?;

    // Reset 2FA: uma enrols, the Owner turns it off.
    let (uma, _, _) = auth.connect(&tokens.token).await?;
    let setup = uma
        .request::<TotpSetup>(PasswordParams {
            password: chosen.clone(),
        })
        .await?;
    let mut used = Vec::new();
    let tokens = uma
        .request::<TotpConfirm>(TotpConfirmParams {
            setup_token: setup.setup_token,
            code: fresh_totp_code(&setup.secret, &mut used).await?,
        })
        .await?;
    let uma_login = |password: &str| LoginRequest {
        identity: "uma".into(),
        password: password.into(),
        ..Default::default()
    };
    // Sign in on another device. A password reset must invalidate both
    // that session and an outstanding challenge, without disabling 2FA.
    let LoginResponse::TwoFactorRequired { challenge_token } =
        auth.login(&uma_login(&chosen)).await?
    else {
        bail!("uma needs 2FA")
    };
    let device = auth
        .verify_2fa(&Verify2faRequest {
            challenge_token,
            code: fresh_totp_code(&setup.secret, &mut used).await?,
            is_recovery_code: false,
        })
        .await?;
    auth.connect(&device.token).await?;
    let LoginResponse::TwoFactorRequired { challenge_token } =
        auth.login(&uma_login(&chosen)).await?
    else {
        bail!("uma needs 2FA")
    };
    let temporary = test_password();
    olive
        .request::<ResetUserPassword>(reset(&temporary))
        .await?;
    expect_err(
        auth.refresh(&device.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    expect_err(
        auth.refresh(&tokens.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    let recovery = |challenge_token| Verify2faRequest {
        challenge_token,
        code: setup.recovery_codes[0].clone(),
        is_recovery_code: true,
    };
    expect_err(
        auth.verify_2fa(&recovery(challenge_token)).await,
        ErrorCode::Unauthorized,
    )?;
    let LoginResponse::TwoFactorRequired { challenge_token } =
        auth.login(&uma_login(&temporary)).await?
    else {
        bail!("password reset removed 2FA")
    };
    let request = recovery(challenge_token);
    let temp = auth.verify_2fa(&request).await?;
    expect_err(auth.verify_2fa(&request).await, ErrorCode::Unauthorized)?;
    let (locked, ready, _) = auth.connect(&temp.token).await?;
    ensure(
        ready.me.totp_enabled && ready.me.must_change_password,
        "2FA preserved during forced change",
    )?;
    let tokens = locked
        .request::<ChangePassword>(ChangePasswordParams {
            current_password: temporary,
            new_password: chosen.clone(),
        })
        .await?;
    let (_uma, _, mut uma_events) = auth.connect(&tokens.token).await?;
    expect_err(
        olive
            .request::<ResetUserTotp>(proof(uma_id, "wrong-password"))
            .await,
        ErrorCode::BadRequest,
    )?;
    olive
        .request::<ResetUserTotp>(proof(uma_id, &owner_password))
        .await?;
    ensure(
        wait_closed(&mut uma_events).await?.code == close::KICKED,
        "the 2FA reset closes uma",
    )?;
    let tokens = login(&auth, "uma", &chosen).await?;
    expect_err(
        olive
            .request::<ResetUserTotp>(proof(uma_id, &owner_password))
            .await,
        ErrorCode::BadRequest,
    )?;

    // Delete.
    let (_uma, ready, mut uma_events) = auth.connect(&tokens.token).await?;
    ensure(
        ready.me.reset_notices.len() == 2
            && ready.me.reset_notices.iter().all(|notice| {
                notice.starts_with(&public_owner) && !notice.contains(&olive_ready.me.identity)
            })
            && ready.me.reset_notices[0].contains("two-factor authentication"),
        "both resets are visible after sign-in",
    )?;
    olive.request::<DeleteUser>(target).await?;
    ensure(
        wait_closed(&mut uma_events).await?.code == close::KICKED,
        "deletion closes uma",
    )?;
    wait_for(&mut olive_events, |e| {
        matches!(e, Event::UserDeleted(d) if d.id == uma_id).then_some(())
    })
    .await?;
    match auth.connect(&tokens.token).await {
        Err(ripcord_client::Error::Closed(Some(info))) if info.code == close::UNAUTHORIZED => {}
        other => bail!(
            "a deleted user's token should close with UNAUTHORIZED, got {:?}",
            other.map(|_| ())
        ),
    }
    expect_err(
        olive.request::<DeleteUser>(target).await,
        ErrorCode::NotFound,
    )?;
    // The identity is free again: signing in registers a new account.
    let (_, _, ready, _) = connect(&auth, "uma", &test_password()).await?;
    ensure(ready.me.id != uma_id, "a new account, not the deleted one")?;

    olive
        .request::<DeleteRole>(RoleIdParams {
            role_id: moderators.id,
        })
        .await?;
    Ok(())
}
