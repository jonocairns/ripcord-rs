# Dusk Quiet: Ripcord’s UI guide

People should be able to glance at Ripcord during a game and tell which channel is open, who’s talking and whether their mic is live. Keep navigation quiet, give messages room and make changes of state unmistakable.

The theme defines colours, typography and spacing by purpose. Components decide which state to show. For example, a channel row pairs a `selected` background with an `accent` icon. Changing the palette shouldn’t require editing the row.

## Start with a working example

| Platform | Theme and scale | Component library in a debug build |
| --- | --- | --- |
| Desktop | [theme.rs](../crates/desktop/src/theme.rs): `palette(cx)`, `type_role`, `space`, `radius`, `size` | [Developer → Component library](../crates/desktop/src/library.rs) on the connection screen or in Settings |
| iOS | [RipcordTheme.swift](../ios/Ripcord/RipcordTheme.swift): `palette`, `Typography`, `Space`, `Radius`, `Size` | [Developer → Component library](../ios/Ripcord/ComponentLibrary.swift) on the sign-in screen or in Settings |
| Android | [RipcordTheme.kt](../android/app/src/main/java/nz/ripcord/RipcordTheme.kt): `Dusk` and Material 3 typography | Run the [emulator flows](../android/README.md) against the disposable server. |

Reuse the components behind these examples. The libraries use local data so you can try states without sending messages or changing a call. Show new shared states there. Keep exact values in the theme files and update this guide when a design rule changes.

On desktop, **try base controls in the component library first**. Look for a working example before building one. If a button, input, picker or other control is missing a state, add it to [widgets](../crates/desktop/src/widgets.rs) and exercise it in [the library](../crates/desktop/src/library.rs) with local data. Check hover, keyboard focus, disabled states and narrow layouts there, then use the same control in the feature. Keep real actions and data in the feature, out of the example.

On iOS, choose Messages, Navigation, Voice or Controls. Select a component and use the bottom panel to change its state, appearance and text size. Check the same example with larger text before resetting it.

On Android, keep the iOS colour roles and artwork. Use Compose controls with at least 48 dp touch targets and respect system font size and contrast. Check [home navigation](../android/app/src/main/java/nz/ripcord/SignedInRoot.kt) on both sides of 600 dp: the bottom bar becomes a navigation rail. System Back should close the topmost sheet or detail view without losing the reader’s place.

## Give each visual cue one job

- Use `navigation` for sidebars, `chat` for the main surface, `raised` for previews and popovers, and `stage` behind video. Group ordinary content with spacing and headings.
- Use `heading` for hierarchy, `body` for reading and `secondary` for supporting detail. Reserve the accent for actions, focus and emphasis. Use `mention`, `reaction`, `online`, `away`, `silenced` and `danger` for their named states, plus `speaking` on iOS. Pair important states with text or an icon. Keep selection visible after hover ends.
- Keep fixed UI colours in the palette. User-chosen role and profile colours are content. Check `apply_palette` before overriding desktop controls: `gpui-component` calls the action colour `primary` and the highlighted fill `accent`.
- Use the shared [desktop controls](../crates/desktop/src/widgets.rs) for buttons, switches, checkboxes, sliders and dropdowns. Show a pointing hand only on enabled controls, including the whole row of a dropdown option or menu action. Apply `.when(condition, widgets::disable)` or `.when(busy, widgets::loading)` to buttons so the cursor changes with the control.
- In desktop lists, use `widgets::list_item` to start each section with a full-width rule and align the dividers between rows with the leading icon and trailing control. Use `widgets::row_button` when the whole row responds. Keep the rounded highlight clear of both rules without shrinking the click target. Leave navigation rows rounded and undivided.
- On desktop, show a scrollbar whenever content overflows, even at rest. Use `overflow_y_scrollbar()` for ordinary lists. If a view already tracks scrolling, attach the scrollbar to the same handle. A sheet already scrolls its body.
- Use the type roles and spacing scale. Desktop uses Figtree and zoom-aware `ui` units. Pass rems directly to GPUI and resolve them once for pixel-only APIs. iOS shares the dark palette and hierarchy while supporting light appearance, Increased Contrast and Dynamic Type. Keep touch targets at least 44 × 44 points.

## Match the control to what happens next

Make the effect clear before someone acts. If live and draft controls share a page, say which apply immediately and which need Save. When only part of an editor is locked, name that part: “Permissions locked” leaves room for an editable role name and colour.

| Situation | Pattern |
| --- | --- |
| Reading and replying | Reuse [message rows and reactions](../crates/desktop/src/messages.rs) and the [composer](../crates/desktop/src/composer.rs). On iOS start with [MessageContent](../ios/Ripcord/MessageParts.swift) and [ChatComposer](../ios/Ripcord/ChatComposer.swift). |
| Moving around on iOS | Channels, Messages and Settings share a [Dusk header](../ios/Ripcord/HomeHeader.swift), rounded list surface and [floating dock](../ios/Ripcord/HomeDock.swift). The call row sits above the tabs so they stay put. Hide the tabs on pushed screens and keep the call controls below the composer, above the keyboard. |
| In a call | Keep mic, deafen and sharing states visible without hover. Reuse the [desktop call panel](../crates/desktop/src/chat.rs), [in-call controls](../crates/desktop/src/chat/call.rs) or [iOS voice bar](../ios/Ripcord/VoiceBar.swift). |
| Independent preference | Use a flat [settings row](../crates/desktop/src/settings.rs) with a label, short consequence and trailing control. A device change applies immediately. Stack wide controls below the label when space runs out. |
| Related changes | Put labels above inputs and previews beside drafts. End with quiet Cancel and a specific action such as Save profile. Keep both shortcuts and the [release delay](../crates/desktop/src/settings/delay.rs) together so people can swap keys before saving. |
| Managing a list | Put creation above the list. Keep row actions reachable and expand [complex editors](../crates/desktop/src/settings/admin.rs) in place. Mark unsaved rows. Separate destructive actions from Save and name the target in the confirmation. |

Try the [desktop settings controls](../crates/desktop/src/settings/controls.rs) in **Component library → Server settings**. Show both choices and their consequences together when a switch would hide the alternative. Keep the save bar outside the scroll area and show it only for a draft. Expand a summary row on the page background, with an inset accent rail to connect the fields to their row. Use a tinted shield for a role and an avatar for a person.

Use sentence case and short verbs. Explain correctable errors beside the field and preserve the rest of the draft. Give icon buttons accessible names. Keep keyboard focus visible and respect reduced motion.

On iOS use the native bold `home` title and dark Dusk artwork in both appearances. Keep names as entered, the server chevron tappable and the account’s avatar and status inside Settings. Crop the left ridge of [desktop’s Dusk artwork](../crates/desktop/src/dusk.png) behind the header and top safe area only. Keep the sun out of view, shade the title side and switch to the plain tint for Increase Contrast. Keep the Ripcord mark off the headers. Centre it while a saved session connects and use it for **Settings → About Ripcord**, separate from sign-out. Try the headers, connecting screen and About in the DEBUG library.

In [Channels](../ios/Ripcord/ChannelListView.swift), open Members from the online strip. Keep channel order and show the latest unread author and message on one line with the count, without a dot or time. Keep every voice seat visible under its room. Use a speaking ring, one audio state (deafened takes precedence over muted), a separate local mute, and camera and display icons for live media. Offer a muted join by default.

In [Members](../ios/Ripcord/MembersView.swift), keep messaging one tap away. Put blocking and owner actions in the member sheet. A block prevents messaging, not the owner’s access to account recovery. For [two-factor setup](../ios/Ripcord/AccountSettings.swift), show all three steps up front and keep the sign-out warning beside the action that ends other sessions.

In an [iOS voice channel](../ios/Ripcord/VoiceChannelView.swift), keep people in place as speakers change. Mark the speaker with a ring and a waveform. Leave a quiet open mic unlabelled. Reserve “Listen only” for a call where you can’t use your microphone.

## Check the rendered result

- Inspect the real screen at ordinary and narrow widths, including 150% desktop zoom or large iOS text. Try a long name and the relevant selected, disabled, error or empty state. Check that labels, focus and actions remain visible.
- Check contrast on the surface people actually see, including overlays. Aim for at least 4.5:1 for normal text and 3:1 for essential control cues. For palette changes, check the desktop [contrast tests](../crates/desktop/src/theme.rs) and [fixed-colour guard](../crates/desktop/tests/theme.rs), plus [iOS theme tests](../ios/RipcordTests/RipcordThemeTests.swift) for shared colours and adaptive appearances.
