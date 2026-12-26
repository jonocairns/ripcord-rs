# Saved servers PRD

Ripcord should remember several server logins on each device and connect to **one server at a time**. On desktop and iOS, a member can switch communities and come back without signing out or re-entering a valid login.

Today a new saved login replaces the previous one. The desktop vault and iOS Keychain already support resuming a session, so this feature needs no server, protocol, database or operator changes. The list stays on this device. Each server still owns its accounts and permissions.

## Switch from the server name

**Use the header menu on all platforms.** We expect people to switch infrequently, so the switcher takes no permanent space away from chat or channels. Leave the icon rail and search out of the first release.

With one saved server, open it as usual. Keep **Add server** in the server-name menu without showing a one-item picker. On iOS, keep Members, Blocked members and Sign out where they are for these users.

With multiple servers, click the name above the desktop channel list or tap it on the iOS Channels tab, then choose a server. On Windows, macOS and Linux, anchor the menu below the name and keep it within the sidebar when it fits. Preserve window dragging outside the button. On iOS, use a bottom sheet with the current server’s actions below the list and keep the Members shortcut in the header.

Show the last known name, cached icon or initial, account and host including any non-default port. Mark the current row with a check. Two servers can share a name or logo. Keep the order stable, let long lists scroll and never contact inactive servers just to draw the list.

## Switching keeps the old login

1. **Add server** opens the existing HTTPS sign-in flow, including the operator notice, invites, join password and 2FA where required. Keep the current session intact during sign-in. Cancel or a failed login returns to it. Save one login per normalised HTTPS address. If already saved, offer the existing entry rather than overwriting it.
2. **Choose a server.** Choosing the current row simply closes the picker. Otherwise, switch immediately unless it would interrupt a call or lose work. In voice, show the destination and offer **Stay in call** or **Leave and switch**. Warn about discarded drafts or interrupted uploads before leaving. Cancelling preserves the call and work.
3. **Connect.** Stop capture and leave voice, save the latest credentials, then disconnect without logging out. Show the destination while connecting and prevent duplicate attempts. Open its normal landing view with fresh state. Never auto-join voice. Restart resumes the last successfully opened server, even if a later switch failed.
4. **Manage servers.** Confirm the named server, account and host before removing it. Sign out removes the active login and attempts revocation. Forget removes an inactive login locally without opening it. Neither deletes the account. If the active login goes away, show the remaining choices, or sign-in if none remain. “Sign out everywhere” applies only to that account on that server.

## A failed switch must leave a way back

| What happened | What the client does |
| --- | --- |
| Offline or certificate failure | Preserve the login. Offer Try again and Choose server, including on launch. Never weaken HTTPS checks. |
| Expired or revoked login | Ask for sign-in on that entry only. The current server issues 30-day refresh tokens. A ban shows the refusal instead of looping. |
| Secure storage locked or write failed | Offer retry. Never claim a login was saved or silently drop the only fresh token. A temporary login must not replace a saved one. |
| iOS alert for another server | Never open a matching channel ID on the active server or switch automatically. Keep existing server and account checks. |

## Release checks for both clients

- [ ] Upgrade an existing single login without re-authentication or a server choice on launch. Find Add server from the header. After removing the second server, check the menu returns to its single-server layout.
- [ ] With two valid logins and no call or unsaved work, switch both ways in two clicks or taps from the channel list. Restart and confirm only the last successfully opened server gets a live connection.
- [ ] Use identical server names and overlapping user and channel IDs. Check messages, drafts, files, member settings, alerts and queued diagnostics never cross sessions. Device preferences stay put.
- [ ] Switch during refresh, reconnect and upload. A late result can update only its original login, never restore a forgotten one or take over the new screen. Bind tokens to their original HTTPS address in secure storage. Keep Preview separate.
- [ ] Cancel and confirm a switch while sharing in voice. Check the first keeps audio and sharing live and the second stops both, even if the destination fails.
- [ ] Exercise offline recovery, expired credentials, locked storage and removing the last login. Verify the other saved sessions still resume independently.
- [ ] Try keyboard navigation and Escape, VoiceOver, 44-point touch targets, 150% desktop zoom and large iOS text with long and duplicate names.

**Out of scope:** multiple accounts at one address, syncing the list across devices, simultaneous connections, aggregated unread counts and background polling. Existing iOS push delivery is separate from a live connection.
