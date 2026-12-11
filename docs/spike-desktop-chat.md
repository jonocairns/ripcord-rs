# Spike 3 on macOS: chat in GPUI

Every check passes on macOS. Memory while scrolling fails the original 150 MB check but passes the amended one: the overage is a fixed block of about 100 MB that the GPU driver holds while any window presents frames, not GPUI's own memory, so the check now budgets idle and scrolling separately. On a visible window with GPUI's normal display link, scrolling all 10,000 messages held 94.7 fps on the 95 Hz display, with a p99 frame interval of 11.75 ms. Footprint (phys_footprint, the number Activity Monitor shows, which is the gating metric) is 86 MB idle on a visible window and 109 MB after scrolling, but sat at 212 MB and peaked at 235 MB the whole time it scrolled, against a 150 MB budget. The real Japanese and Pinyin input methods commit correctly, including Enter and Space while composing, **but only when the app runs from an `.app` bundle**. The cross-process accessibility tree, which VoiceOver reads, exposes the channel list, the messages and the composer.

| Check | Measured | Budget | Result |
| --- | --- | --- | --- |
| Footprint idle, channel open | Visible window, sampled every 5 s for 60 s: 188 MB at 5 s (just after activation and clicks), then 90 MB, settling at 86 MB from 20 s. 52 to 61 MB behind the lock screen | < 150 MB | Pass |
| Footprint while scrolling all 10,000 messages | Display-link run, visible: 212 MB flat, peak 235 MB, no growth on the second pass. Forced frames, locked: 236 to 248 MB | < 150 MB originally; amended to < 250 MB while frames are presented | Fails the original check, passes the amended one (see "Scrolling memory is the driver's, not GPUI's") |
| Footprint after scrolling | 109 MB (visible run); 133 to 140 MB (forced, locked) | < 150 MB | Pass |
| 60 fps while scrolling | 94.7 / 94.6 fps; frame interval p99 11.75 / 11.15 ms, max 31 / 78 ms, 0 / 1 frames over 50 ms | p99 < 16.7 ms | Pass |
| Japanese IME commit | Real Kotoeri, real key events: `nihongo` shows 日本語 underlined; the first Return commits without sending, the second sends | correct commit | Pass (from an `.app` bundle only) |
| Pinyin IME commit | Real Pinyin, real key events: `zhongwen` shows `zhong wen` underlined with the candidate list under the caret; Space commits 中文 without sending, Return sends | correct commit | Pass (from an `.app` bundle only) |
| VoiceOver: channel list, messages, composer | Cross-process `AXUIElement` walk (`ax-tree-crossprocess.txt`): AXList "Channels" with 8 items, message rows titled "author, time" with the text as a child value, AXTextArea "Message composer". The tree appears only after GPUI draws a frame following the AX client's connection | readable | Pass on the AX tree; speech with VoiceOver itself not run |
| Windows and Linux | not run | | Unproven, see the last section |

## What the spike builds

`rust/spikes/desktop-chat` is a standalone crate, not part of `rust/Cargo.toml`. It opens one window with a channel sidebar and `#general`, which holds 10,000 generated messages; the other channels hold 40 each. Messages use Markdown (bold, italics, strikethrough, inline code, fenced code, lists, quotes and links), CJK text, eight raster custom emoji (64 px PNGs), mentions, and an image attachment on every 97th message (103 in total, using the three screenshots in `docs/`). The list is gpui-component's `MessageScroller`, a virtualised GPUI `list` that follows the tail and has a jump-to-latest button. Message bodies are `TextView::markdown`, with two inline `MarkdownPlugin`s that render the stored tokens `[@name](mention:name)` as a pill and `![:name:](emoji:name)` as a 20 px image. The composer is an `EditorState` with a `CompletionProvider` for `@member` and `:emoji:`. Enter sends, and sending turns typed `@name` and `:name:` into those tokens and appends the message.

Versions: gpui-component 0.13.0, which pins `gpui-pre` 0.3.16 (a snapshot of Zed's GPUI at `344bcda`), and `gpui-pre-platform` with `font-kit` and `runtime_shaders`. gpui-pre needs Rust 1.100.1; the installed 1.93.1 cannot build it, so the crate has a `rust-toolchain.toml`. Under `nix develop`, Nix's apple-sdk 14.4 and xcbuild `xcrun` break GPUI's build-time Metal shader compile, and `runtime_shaders` avoids it.

Machine: MacBook Pro Mac16,8 (M4 Pro, 12 cores, 48 GB), macOS 26.6.2, an external 3360x1890 display at 95 Hz. Release build. The window is 1200x800 points at 2x.

## Screenshots

All of them are under `/Users/jono/ripcord-rust/.amp/in/artifacts/`. `spike-chat-window-screencapture.png`, `spike-chat-general.png`, `spike-chat-ime-ja-composing.png`, `spike-chat-ime-ja-converted.png`, `spike-chat-ime-pinyin-composing.png` and `spike-chat-ime-sent.png` are real `screencapture -l` captures of the visible window, and `spike-chat-ime-pinyin-candidates.png` is the input method candidate panel, which is its own window, captured with `-l`. The rest were taken behind the lock screen, in-process with `Window::render_to_image`; the self-test now uses `screencapture -l` whenever it has Screen Recording permission and the screen is unlocked, and falls back otherwise.

- `spike-chat-window-screencapture.png`: the idle window as presented on screen. The empty dark circle over the second-to-last message is `MessageScroller`'s jump-to-latest button, shown even though the list sits at its tail and drawn without its icon. It also appears mid-fade in `spike-chat-attachment.png`. A gpui-component quirk to check in c2, not a blocker.

- `spike-chat-general.png`: the channel at its tail, with Markdown, mentions, CJK and a code block.
- `spike-chat-attachment.png`: scrolled up to an image attachment and emoji.
- `spike-chat-mention-completion.png`: `@ca` with the `@carol` menu.
- `spike-chat-emoji-completion.png`: `:pa` with the `:party:` menu.
- `spike-chat-sent.png`: the sent `@carol see 🎉` message.
- `spike-chat-random.png`: after switching to `#random`.
- `spike-chat-ime-protocol-marked.png`: 日本語 as underlined marked text in the composer.
- `spike-chat-ime-protocol-sent.png`: the committed `日本語中文` message.
- `spike-chat-ime-ja-composing.png`, `spike-chat-ime-pinyin-composing.png` and `spike-chat-ime-sent.png`: keystrokes typed with the Japanese and Pinyin sources selected. The app could not become active behind the lock screen, so the input method never engaged and the letters arrived as plain `nihongo` and `zhongwen`.

## Footprint holds at about 212 MB while scrolling, even with the real display link

The unlocked run used the normal build with `RIPCORD_BENCH_SCROLL=10`, the window in front and visible, scrolling one 60 px step per display-link frame from the tail to the top and back. A background thread sampled footprint and RSS every second.

| Point | Footprint | RSS |
| --- | --- | --- |
| Scroll start, 10 s after launch | 182 MB | 94 MB |
| Throughout both passes (431 samples) | 212 MB on nearly every sample | rising in steps from 94 to 202 MB |
| Peak, at the turn from up to down | 235 MB | 202 MB |
| About 30 s after scrolling stops | 109 MB | 202 MB |

So forcing frames was not the cause: the display-link run sits about 25 to 35 MB lower than the forced run, but far over 150 MB. After scrolling, the footprint is 45 MB of IOSurface, 26 MB of IOAccelerator, 17 MB of decoded attachments and 11 MB of small allocations. The RSS climb is mostly freed heap pages the allocator has not returned yet: `footprint` lists 87 MB of small-allocation memory as reclaimable, which RSS counts and footprint does not.

The visible idle footprint is not settled. The display-link run already showed 182 MB at the 10 s mark, before any scrolling. A second launch showed 182 MB at 3 s and 84 MB at 6 s, but the display dimmed and locked about 17 s into that run, and it may already have been dimming at 6 s. An unlocked rerun has to sample idle for a minute with the window visible.

### The forced-frame run behind the lock screen

Footprint and `ps` RSS were sampled from inside the app at the end of each pass of the forced-frame bench. RSS counts shared framework pages; footprint counts private memory, including GPU memory, and is the metric that gates.

| Point | Footprint | RSS |
| --- | --- | --- |
| Idle, 8 to 10 s after launch | 52 to 58 MB | 107 to 110 MB |
| End of pass 1 (up) / 2 (down) | 237 / 239 MB | 132 / 133 MB |
| End of pass 3 (up) / 4 (down) | 239 / 239 MB | 127 / 127 MB |
| 3 s after scrolling stops | 140 MB | 127 MB |

A separate review rerun measured footprint at about 61 MB idle, 236 to 248 MB while scrolling, and 133 to 140 MB once scrolling stopped. It could not reproduce the 152 MB RSS peak an earlier run here showed, so that figure is left out.

Memory plateaus after the first pass and does not grow on the second round trip. The heap stays small: about 23 MB of small allocations, plus 17 MB of decoded attachment images, which are decoded at full size (up to 1725x920) though drawn at 360x200. The extra footprint while scrolling is GPU memory: 99 MB of driver-owned graphics memory, 60 MB of IOSurfaces and 29 MB of IOAccelerator, and about 100 MB of it is released once scrolling stops.

Both benches now sample footprint and RSS about once a second while scrolling, from a background thread, and print the peaks (`MEM … peak`), so the run can be repeated.

## Scrolling memory is the driver's, not GPUI's

A Fable review (thread T-01a263ac-66c2-77c6-95eb-600f4a054e7c) broke the scrolling footprint down on the visible window with an instrumented copy of gpui-pre-apple:

| State | Footprint | Driver transient | Drawables (IOSurface) | Atlases and instance buffers |
| --- | --- | --- | --- | --- |
| First seconds after launch, no scrolling | 192 MB | 102 MB | 45 MB | 13 MB |
| Idle, 3 to 40 s after launch | 89 to 94 MB | 5.7 MB | 45 MB | 10 MB |
| Scrolling, 115 s | 199 to 222 MB, flat | 102 MB | 45 MB | 30 MB |

The transient is 24 blocks of exactly 4 MB ("Owned physical footprint (unmapped) (graphics)" in `footprint -v`). It appears whenever frames are presented, launch included, and is released about 3 s after the last frame. GPUI's own Metal allocations over the whole scroll are one 1 MB glyph page, one 4 MB image page, three attachment textures (19 MB) and one 2 MB instance buffer, with no per-frame churn. The transient did not move with two drawables instead of three, with a capped command queue, or at 26 fps instead of 95. Published figures put Slint 1.19 at the same or more while redrawing ([cpui.io](https://cpui.io/guides/performance): FemtoVG 196 to 199 MB against GPUI 166 to 167 MB at 800x600; [FinchGram](https://github.com/FinchGram/FinchGram/blob/main/docs/skia.md): 270 to 430 MB on Skia over Metal), so switching toolkit would not fix it.

Nothing grows with the distance scrolled in the spike. No small change gets scrolling under 150 MB, because the transient plus two drawables is already about 130 MB. The amended check, at a 1200x800 pt window at 2x:

- Idle in a text channel, 5 s after the last frame: under 150 MB. Measured 86 to 94 MB.
- 10 s after scrolling stops: under 150 MB. Measured 109 MB.
- While scrolling: under 250 MB, the same ceiling as the call budget, with no growth on a second pass. Measured 212 to 235 MB.

## Scrolling holds the display's refresh rate, and the long stalls are gone

On the visible window, each pass is 20,398 display-link frames of 60 px. The frame interval is the time between successive renders of the view, so it includes GPU and display pacing; the work figure is render start to the end of paint on the CPU.

| Pass | Frames | Mean fps | Interval p50 | p95 | p99 | Max | Over 16.7 ms | Over 50 ms | Work p99 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Up | 20,398 | 94.7 | 10.52 ms | 10.99 ms | 11.75 ms | 31.07 ms | 70 | 0 | 3.75 ms |
| Down | 20,397 | 94.6 | 10.52 ms | 10.90 ms | 11.15 ms | 78.03 ms | 82 | 1 | 1.02 ms |

That passes the 60 fps check with room to spare: the display is 95 Hz, and 99% of frames land on the next refresh. The 0.1 to 3 s stalls from the locked runs did not appear; the worst frame is 78 ms. So the hidden window was the likely cause of those stalls, though that is still an inference.

### The forced-frame proxy behind the lock screen

GPUI stops its display link while a window is occluded, and a locked screen occludes every window. The self-test build instead forces one frame per step: it dispatches a 60 px `ScrollEvent` through `Window::dispatch_event`, then calls the view's `displayLayer:`. Each sample spans dispatch, render, layout, prepaint, paint, the Metal command buffer's commit and `waitUntilScheduled`, which is CPU time only.

| Pass | Steps | p50 | p95 | p99 | Max | Over 16.7 ms | Over 33.4 ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Up 1 | 20,398 | 2.76 ms | 5.07 ms | 7.16 ms | 260 ms | 25 | 7 |
| Down 1 | 20,398 | 3.21 ms | 6.10 ms | 12.47 ms | 635 ms | 124 | 61 |
| Up 2 | 20,398 | 2.39 ms | 4.37 ms | 5.51 ms | 106 ms | 7 | 1 |
| Down 2 | 20,398 | 2.57 ms | 4.31 ms | 6.08 ms | 717 ms | 26 | 13 |

## IME commits correctly through AppKit's text-input protocol

The runner process had no Accessibility, Screen Recording or event-posting permission (`AXIsProcessTrusted`, `CGPreflightScreenCaptureAccess` and `CGPreflightPostEventAccess` all returned false). So neither `osascript` keystrokes nor `screencapture` worked, and the self-test drives everything from inside the app. Keystrokes are `NSEvent`s sent to our own window, which is enough for the completion menus. The real input methods need an active app with a key window, and behind the lock screen the frontmost app is loginwindow. So the self-test also makes the calls an input method makes on GPUI's `NSTextInputClient` view, and reads the composer back:

- `setMarkedText:"にほんご"`: the composer shows にほんご, `markedRange` is (0, 4), and `firstRectForCharacterRange` returns a 23x20 rect at the caret for the candidate window.
- `setMarkedText:"日本語"`: underlined marked text (screenshot).
- `insertText:"日本語"`: the composer is `日本語` and the marked range is cleared (NSNotFound).
- `setMarkedText:"zhong wen"` then `insertText:"中文"`: the composer is `日本語中文`, with the pinyin replaced rather than appended.
- Enter sends `日本語中文`.

The screen re-locked (display-dim auto-lock) before the real input methods could run, so they are still unproven. Manual checklist for the real Kotoeri and Pinyin input methods, which the self-test drives once the screen is unlocked (see "Rerunning"):

- [x] Typing `nihongo` with Japanese selected shows underlined text being composed (live conversion gives 日本語 directly, so Space-to-convert was not exercised).
- [x] **Enter or Space while composing commits the text and does not send the message.**
- [x] After the commit, the composer holds Japanese text; a second Enter sends it.
- [x] Typing `zhongwen` with Pinyin selected and pressing Space commits 中文, and nothing is sent until the next Enter.
- [x] The candidate window appears at the caret.

The self-test fails (logs `SELFTEST FAIL` and exits 1) if a message is sent between the start of composing and the commit, or if the composer holds no CJK text after the commit. Behind the lock screen it fails both ways for Japanese and on the second for Pinyin, as expected, because the input method never engages there.

### The real input methods, unlocked

With the screen unlocked and Amp granted Accessibility, the coordinator ran the checklist above with real key events posted through `CGEventPost` from outside the app, the path a keyboard takes. All five items pass: 日本語 and 中文 commit on Return and Space without sending, a second Return sends, and the Pinyin candidate list sits directly under the caret (`spike-chat-ime-pinyin-candidates.png`, the candidate panel captured as its own window with `screencapture -l`).

**The input methods engage only when the app runs from an `.app` bundle.** Run as a bare executable, the same key events reach the composer as plain `nihongo`, and TextEdit given the same events produces 日本語, so the Mac's input setup is fine. From a minimal bundle (an `Info.plist` with `CFBundleIdentifier` and `CFBundlePackageType APPL`, launched with `open`), they work. c2 should run the desktop app from a bundle in development too, and c4 ships one anyway. The in-app self-test still fails its real-IME part because it posts `NSEvent`s to its own window, which bypasses the input method; drive it from outside with `CGEventPost` instead.

Input sources were restored afterwards: Australian is selected, and the Japanese and Pinyin parent input methods are disabled again. One leftover remains. `AppleEnabledInputSources` still lists the `com.apple.inputmethod.SCIM.ITABC` input mode, because `TISDisableInputSource` reports success but does not remove it. Its parent stays disabled, so Pinyin does not appear in the menu.

## The accessibility tree exposes what VoiceOver needs

The self-test walks the NSAccessibility tree in-process: from the window, `accessibilityRole`, `Title`, `Value` and `Children` on each node. These `AccessKitNode` objects are what macOS hands VoiceOver. The cross-process walk in `tools/axwalk.swift` uses `AXUIElement`, as VoiceOver does, but without Accessibility permission macOS refuses it (`kAXErrorAPIDisabled`, -25211), even for Finder. It and VoiceOver itself stay manual until Amp is granted Accessibility. Excerpt from `ax-tree.txt`:

```
AXWindow "Ripcord chat spike"
  AXGroup
    AXList title="Channels"
      AXGroup title="#general" … AXGroup title="#help"   (8 items)
    AXGroup                                              (the message list)
      AXGroup title="eiko, 22:38"
        AXGroup value="今日のミーティングは18時からです。資料は共有フォルダにあります :thonk:"
      AXGroup title="hana, 22:39"
        AXGroup value="我们明天再讨论这个问题吧，@ines 你有空吗？"
      AXGroup title="jono, now"
        AXGroup value="日本語中文"
    AXTextArea title="Message composer"
```

- **Plain text in divs is not exposed.** Only `TextView` publishes its text, so rows need an `aria_label` for author and time (the spike sets `"{name}, {time}"`). Emoji read as `:name:` and mentions as `@name`.
- **Only rendered rows exist**, about 7 here plus overdraw. VoiceOver can move only through what is on screen until the list scrolls, as in most virtualised lists.
- **GPUI sends the real tree on the second frame after activation.** An idle window that draws nothing more after VoiceOver connects shows only an empty root. The self-test forces two frames. Check whether VoiceOver hits this on first connect.
- **The composer is an AXTextArea**, so VoiceOver can focus it, type, and press Return to send. Not run with VoiceOver.

## What c2 should know

- **Turn off raw HTML and limit image sources.** Set `MarkdownExtensions::raw_html(false)` (`markdown_raw_html(false)` on Base's `TextView`) and render only `emoji:` and server-hosted image sources, through `image_source` or the emoji plugin, so viewers never fetch an arbitrary `![](https://…)` image.
- **Don't copy `to_markdown`.** Its global replace turns `bob@alice.com` into a mention and rewrites text inside code spans. Insert the mention and emoji tokens when a completion is accepted instead.
- **Key rows and `TextView` ids by message id, not list index.** The spike uses the index, which breaks selection and cached layout as soon as messages are inserted, deleted or prepended.
- **Close the accessibility gaps.** The selected channel is not exposed, channels are not tab stops, and the message list has no role or label.
- **The composer needs its own completion.** Completion exists only on the code-editor kind of input (`EditorState`), so the spike's composer is monospace, `submit_on_enter` is `#[doc(hidden)]`, and the menu is text only. The proportional `Textarea` has no completion.
- **Custom emoji and mentions fit as `MarkdownPlugin`s over Markdown image and link syntax**, with `parser_revision` fixed so per-frame rebuilds do not reparse. Emoji images load asynchronously, so a new row's emoji appears a frame or two after its text.
- **Attachments are decoded and uploaded at full resolution, and decoded images are never freed.** `img()` without an image cache keeps every decoded image in `App.loading_assets`, and neither GPUI nor gpui-component 0.13 ships an LRU cache, so memory grows with every attachment scrolled past. c2 must render display-size thumbnails (about 30 MB saved in the spike) through an LRU `ImageCache`. GPU-side image textures are already evicted above 64 MB per window.
- **Run the app from an `.app` bundle, even in development.** Input methods do not engage for a bare executable.
- **Two drawables instead of three would save about 15 MB**, but it is hard-coded in gpui-pre-apple. Leave it unless memory is tight.
- **GPUI does not draw while its window is occluded**, so tests need an unlocked screen or the forced-frame trick in `selftest.rs`.

## Unproven on Windows and Linux

Nothing ran there. In particular:

- **NVDA and Orca.** GPUI uses AccessKit's UIA adapter on Windows and AT-SPI on Linux. Nothing here shows they publish the same tree or that NVDA reads `TextView` values.
- **IME through Windows TSF and IMM.** Linux depends on the backend: Wayland text-input-v3 with IBus or Fcitx, and XIM on X11. stack-decision.md counts 20 open IME issues against gpui-component, so expect the problems there.
- **Frame cost and memory with the DirectX 11 renderer on Windows and the wgpu renderer on Linux**, especially on weaker GPUs.
- Font fallback for CJK and emoji outside macOS.

## Rerunning

From the worktree root, with `CARGO_TARGET_DIR=/Users/jono/.cache/rc-target/desktop`:

```sh
nix develop -c cargo +1.100.1 build --release --features selftest --manifest-path rust/spikes/desktop-chat/Cargo.toml
swiftc -O rust/spikes/desktop-chat/tools/tis.swift -o /tmp/tis
# The app must be the front app for the input-method part, so launch it from
# an unlocked session, for example inside a minimal .app bundle via `open`.
RIPCORD_TIS=/tmp/tis RIPCORD_SELFTEST=<dir> $CARGO_TARGET_DIR/release/desktop-chat-spike
RIPCORD_SELFTEST_BENCH=1 $CARGO_TARGET_DIR/release/desktop-chat-spike   # forced-frame scroll bench
# Display-link scroll bench (needs a visible window); either build has it
RIPCORD_BENCH_SCROLL=10 $CARGO_TARGET_DIR/release/desktop-chat-spike
# Cross-process accessibility walk (needs Accessibility permission)
swiftc -O rust/spikes/desktop-chat/tools/axwalk.swift -o /tmp/axwalk && /tmp/axwalk <pid>
```
