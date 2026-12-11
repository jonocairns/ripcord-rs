# Spike 3 on macOS: chat in GPUI

No spike 3 check failed outright except memory while scrolling. Footprint (phys_footprint, the number Activity Monitor shows) is the gating metric. It is about 52 to 61 MB idle and settles at 133 to 140 MB after scrolling, inside the 150 MB budget. But it holds at 236 to 248 MB for as long as scrolling runs, so memory has not passed yet. 60 fps, IME and VoiceOver passed only through proxies, measured behind a locked screen, and stay unproven until an unlocked run.

| Check | Measured | Budget | Result |
| --- | --- | --- | --- |
| Footprint idle, channel open | 52 to 61 MB (RSS 107 to 110 MB) | < 150 MB | Pass |
| Footprint after scrolling all 10,000 messages | 133 to 140 MB once scrolling stops; 236 to 248 MB the whole time it scrolls; flat across two round trips | < 150 MB | **Not yet passed** |
| 60 fps while scrolling | Forced-frame CPU time p50 2.4 to 3.2 ms, p99 5.5 to 12.5 ms, max 106 ms to 3 s | 60 fps | Unproven, proxy passed |
| Japanese IME commit | 日本語 marked, underlined, committed and sent through the text-input protocol | correct commit | Unproven, proxy passed |
| Pinyin IME commit | "zhong wen" marked, replaced by 中文 on commit, sent | correct commit | Unproven, proxy passed |
| VoiceOver: channel list, messages, composer | In-process AX tree has an AXList "Channels" with 8 items, rows titled with author and time and valued with the text, and an AXTextArea "Message composer" | readable | Unproven, proxy passed |
| Windows and Linux | not run | | Unproven, see the last section |

## What the spike builds

`rust/spikes/desktop-chat` is a standalone crate, not part of `rust/Cargo.toml`. It opens one window with a channel sidebar and `#general`, which holds 10,000 generated messages; the other channels hold 40 each. Messages use Markdown (bold, italics, strikethrough, inline code, fenced code, lists, quotes and links), CJK text, eight raster custom emoji (64 px PNGs), mentions, and an image attachment on every 97th message (103 in total, using the three screenshots in `docs/`). The list is gpui-component's `MessageScroller`, a virtualised GPUI `list` that follows the tail and has a jump-to-latest button. Message bodies are `TextView::markdown`, with two inline `MarkdownPlugin`s that render the stored tokens `[@name](mention:name)` as a pill and `![:name:](emoji:name)` as a 20 px image. The composer is an `EditorState` with a `CompletionProvider` for `@member` and `:emoji:`. Enter sends, and sending turns typed `@name` and `:name:` into those tokens and appends the message.

Versions: gpui-component 0.13.0, which pins `gpui-pre` 0.3.16 (a snapshot of Zed's GPUI at `344bcda`), and `gpui-pre-platform` with `font-kit` and `runtime_shaders`. gpui-pre needs Rust 1.100.1; the installed 1.93.1 cannot build it, so the crate has a `rust-toolchain.toml`. Under `nix develop`, Nix's apple-sdk 14.4 and xcbuild `xcrun` break GPUI's build-time Metal shader compile, and `runtime_shaders` avoids it.

Machine: MacBook Pro Mac16,8 (M4 Pro, 12 cores, 48 GB), macOS 26.6.2, an external 3360x1890 display at 95 Hz. Release build. The window is 1200x800 points at 2x.

## Screenshots

All of them are under `/Users/jono/ripcord-rust/.amp/in/artifacts/`, taken in-process with `Window::render_to_image`:

- `spike-chat-general.png`: the channel at its tail, with Markdown, mentions, CJK and a code block.
- `spike-chat-attachment.png`: scrolled up to an image attachment and emoji.
- `spike-chat-mention-completion.png`: `@ca` with the `@carol` menu.
- `spike-chat-emoji-completion.png`: `:pa` with the `:party:` menu.
- `spike-chat-sent.png`: the sent `@carol see 🎉` message.
- `spike-chat-random.png`: after switching to `#random`.
- `spike-chat-ime-protocol-marked.png`: 日本語 as underlined marked text in the composer.
- `spike-chat-ime-protocol-sent.png`: the committed `日本語中文` message.
- `spike-chat-ime-ja-*.png`, `spike-chat-ime-pinyin-composing.png` and `spike-chat-ime-sent.png`: keystrokes typed with the Japanese and Pinyin sources selected. The app could not become active behind the lock screen, so the input method never engaged and the letters arrived as plain `nihongo` and `zhongwen`.

## Footprint settles under budget, but holds at about 240 MB while scrolling

Footprint and `ps` RSS were sampled from inside the app at the end of each pass of the forced-frame bench. RSS counts shared framework pages; footprint counts private memory, including GPU memory, and is the metric that gates.

| Point | Footprint | RSS |
| --- | --- | --- |
| Idle, 8 to 10 s after launch | 52 to 58 MB | 107 to 110 MB |
| End of pass 1 (up) / 2 (down) | 237 / 239 MB | 132 / 133 MB |
| End of pass 3 (up) / 4 (down) | 239 / 239 MB | 127 / 127 MB |
| 3 s after scrolling stops | 140 MB | 127 MB |

A separate review rerun measured footprint at about 61 MB idle, 236 to 248 MB while scrolling, and 133 to 140 MB once scrolling stopped. It could not reproduce the 152 MB RSS peak an earlier run here showed, so that figure is left out.

Memory plateaus after the first pass and does not grow on the second round trip. The heap stays small: about 23 MB of small allocations, plus 17 MB of decoded attachment images, which are decoded at full size (up to 1725x920) though drawn at 360x200. The extra footprint while scrolling is GPU memory: 99 MB of driver-owned graphics memory, 60 MB of IOSurfaces and 29 MB of IOAccelerator, and about 100 MB of it is released once scrolling stops.

All of this was measured on the forced-present path described below, behind a lock screen. An unlocked run with the display-link bench must show whether that GPU memory comes from the forced frames or from GPUI itself. Both benches now sample footprint and RSS about once a second while scrolling, from a background thread, and print the peaks (`MEM … peak`), so the run can be repeated.

## Frame cost is a CPU-time proxy; presented FPS is unproven

GPUI stops its display link while a window is occluded, and a locked screen occludes every window. So animation frames, `request_animation_frame`, and a scroll benchmark driven by them never run there. The self-test build instead forces one frame per step. It dispatches a 60 px `ScrollEvent` through `Window::dispatch_event`, then calls the view's `displayLayer:`, which draws synchronously through GPUI's normal frame callback. One pass is 20,398 steps, about 1.22 million px, or 122 px per message.

Each sample spans dispatch, render, layout, prepaint, paint, the Metal command buffer's commit and `waitUntilScheduled`. That is CPU time only. GPU execution time is not in it, and neither is the wait for the display.

| Pass | Steps | p50 | p95 | p99 | Max | Over 16.7 ms | Over 33.4 ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Up 1 | 20,398 | 2.76 ms | 5.07 ms | 7.16 ms | 260 ms | 25 | 7 |
| Down 1 | 20,398 | 3.21 ms | 6.10 ms | 12.47 ms | 635 ms | 124 | 61 |
| Up 2 | 20,398 | 2.39 ms | 4.37 ms | 5.51 ms | 106 ms | 7 | 1 |
| Down 2 | 20,398 | 2.57 ms | 4.31 ms | 6.08 ms | 717 ms | 26 | 13 |

An earlier run of the same bench measured p99 8.66 ms up and 7.17 ms down, with single stalls of 1.0 s and 3.0 s.

**The 0.1 to 3 s stalls are unexplained.** The hidden window is a likely cause, for example waits for a `CAMetalLayer` drawable that an occluded window does not hand back promptly, but that is unproven. Image decoding and text shaping as new rows appear are the other candidates.

Pass condition for the unlocked run: the normal build with `RIPCORD_BENCH_SCROLL=<delay>` scrolls one step per display-link frame and prints the frame interval, the render-to-paint cost, and the per-second memory samples. The window must be in front. Pass means the frame interval's p99 is under 16.7 ms. Report its maximum and the count of frames over 50 ms alongside p99, and whether the stalls remain.

## IME commits correctly through AppKit's text-input protocol

The runner process had no Accessibility, Screen Recording or event-posting permission (`AXIsProcessTrusted`, `CGPreflightScreenCaptureAccess` and `CGPreflightPostEventAccess` all returned false). So neither `osascript` keystrokes nor `screencapture` worked, and the self-test drives everything from inside the app. Keystrokes are `NSEvent`s sent to our own window, which is enough for the completion menus. The real input methods need an active app with a key window, and behind the lock screen the frontmost app is loginwindow. So the self-test also makes the calls an input method makes on GPUI's `NSTextInputClient` view, and reads the composer back:

- `setMarkedText:"にほんご"`: the composer shows にほんご, `markedRange` is (0, 4), and `firstRectForCharacterRange` returns a 23x20 rect at the caret for the candidate window.
- `setMarkedText:"日本語"`: underlined marked text (screenshot).
- `insertText:"日本語"`: the composer is `日本語` and the marked range is cleared (NSNotFound).
- `setMarkedText:"zhong wen"` then `insertText:"中文"`: the composer is `日本語中文`, with the pinyin replaced rather than appended.
- Enter sends `日本語中文`.

Manual checklist for the real Kotoeri and Pinyin input methods, which the self-test drives once the screen is unlocked (see "Rerunning"):

- [ ] Typing `nihongo` with Japanese selected shows underlined kana, and Space opens conversion.
- [ ] **Enter or Space while composing commits the text and does not send the message.**
- [ ] After the commit, the composer holds Japanese text; a second Enter sends it.
- [ ] Typing `zhongwen` with Pinyin selected and pressing Space commits 中文, and nothing is sent until the next Enter.
- [ ] The candidate window appears at the caret.

The self-test fails (logs `SELFTEST FAIL` and exits 1) if a message is sent between the start of composing and the commit, or if the composer holds no CJK text after the commit. Behind the lock screen it fails both ways for Japanese and on the second for Pinyin, as expected, because the input method never engages there.

Input sources were restored afterwards: Australian is selected, and the Japanese and Pinyin parent input methods are disabled again. One leftover remains. `AppleEnabledInputSources` still lists the `com.apple.inputmethod.SCIM.ITABC` input mode, because `TISDisableInputSource` reports success but does not remove it. Its parent stays disabled, so Pinyin does not appear in the menu.

## The accessibility tree exposes what VoiceOver needs

The self-test walks the NSAccessibility tree in-process: from the window, `accessibilityRole`, `Title`, `Value` and `Children` on each node. These `AccessKitNode` objects are what macOS hands VoiceOver. The cross-process `AXUIElement` API needs Accessibility permission, which the runner lacked. Excerpt from `ax-tree.txt`:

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
- **Attachments are decoded and uploaded at full resolution.** Request thumbnails.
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
```
