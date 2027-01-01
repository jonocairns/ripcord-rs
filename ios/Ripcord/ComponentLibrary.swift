#if DEBUG
    import SwiftUI

    /// No session, live microphone or server. Reset also restores system display settings.
    struct ComponentLibrary: View {
        @State private var reset = 0

        var body: some View {
            Bench { reset += 1 }
                .id(reset)
                .environment(\.openURL, OpenURLAction { _ in .discarded })
        }
    }

    private enum Section: String, CaseIterable {
        case messages = "Messages", navigation = "Navigation", voice = "Voice", controls = "Controls"

        func examples(inCall: Bool) -> [Example] {
            switch self {
            case .messages: [.composer, .reactions, .mention, .attachments]
            case .navigation: [.dock, .channels]
            case .voice: inCall ? [.faces, .call] : [.call]
            case .controls: [.save, .name, .error, .empty]
            }
        }
    }

    private enum Example: String {
        case composer = "Composer", reactions = "Reactions", mention = "Mention", attachments = "Attachments"
        case dock = "Home dock", channels = "Channels", faces = "Faces", call = "Voice bar"
        case save = "Save button", name = "Display name", error = "Error banner", empty = "Empty state"
    }

    private struct Bench: View {
        let reset: () -> Void
        @Environment(\.dismiss) private var dismiss
        @Environment(\.colorScheme) private var scheme
        @Environment(\.dynamicTypeSize) private var systemSize
        @State private var appearance: ColorScheme?
        @State private var textSize: DynamicTypeSize?
        @State private var section = Section.messages
        @State private var selection = Example.composer
        @FocusState private var composing: Bool
        @FocusState private var naming: Bool

        @State private var draft = ""
        @State private var reply = ""
        @State private var sending = false
        @State private var action = ChatComposer.Action.send
        @State private var eyes = true
        @State private var fire = false
        @State private var edited = true
        @State private var downloading = false
        @State private var tab = HomeTab.channels
        @State private var showMembers = false
        @State private var unread: Int64 = 2
        @State private var muted = true
        @State private var deafened = false
        @State private var speakerOn = true
        @State private var inCall = true
        @State private var reconnecting = false
        @State private var group = true
        @State private var listenOnly = false
        @State private var cameraLive = false
        @State private var screenLive = false
        @State private var name = "River"
        @State private var saved = "Maya"
        @State private var saving = false
        @State private var confirming = false
        @State private var validation = false
        @State private var searching = false
        private let p = RipcordTheme.palette
        private let avatar = MemberAvatar(name: "River", userId: 2)

        var body: some View {
            NavigationStack {
                ScrollViewReader { proxy in
                    VStack(spacing: 0) {
                        header
                        GeometryReader { bounds in
                            ScrollView {
                                VStack(alignment: .leading, spacing: 0) {
                                    switch section {
                                    case .messages: messages
                                    case .navigation: navigation
                                    case .voice: voice(width: bounds.size.width)
                                    case .controls: controls
                                    }
                                }
                                .padding(.bottom, RipcordTheme.Space.xl)
                                .dynamicTypeSize(textSize ?? systemSize)
                            }
                            .id(section)
                            .scrollDismissesKeyboard(.interactively)
                        }
                        if !composing && !naming { panel(proxy) }
                    }
                    .onChange(of: composing) { _, focused in
                        if focused { selection = .composer; proxy.scrollTo(Example.composer, anchor: .center) }
                    }
                    .onChange(of: naming) { _, focused in
                        if focused { selection = .name; proxy.scrollTo(Example.name, anchor: .center) }
                    }
                    .background(section == .messages || section == .voice ? p.chat : p.navigation)
                    .toolbar(.hidden, for: .navigationBar)
                }
            }
            .preferredColorScheme(appearance)
            .tint(p.accent)
        }

        private var header: some View {
            HStack(spacing: RipcordTheme.Space.xs) {
                ForEach(Section.allCases, id: \.self) { page in
                    if page != .messages { Spacer(minLength: 0) }
                    Button {
                        composing = false
                        naming = false
                        section = page
                        selection = page.examples(inCall: inCall)[0]
                    } label: {
                        Text(page.rawValue).font(RipcordTheme.Typography.navigation)
                            .fontWeight(section == page ? .semibold : .medium)
                            .foregroundStyle(section == page ? p.heading : p.secondary)
                            .lineLimit(1).minimumScaleFactor(0.75)
                            .frame(minHeight: RipcordTheme.Size.touch)
                            .overlay(alignment: .bottom) {
                                if section == page { Capsule().fill(p.accent).frame(height: 2) }
                            }
                    }
                    .accessibilityIdentifier("bench\(page.rawValue)")
                    .accessibilityAddTraits(section == page ? .isSelected : [])
                }
                Spacer(minLength: 0)
                Button {
                    if composing || naming { composing = false; naming = false } else { dismiss() }
                } label: {
                    Image(systemName: composing || naming ? "keyboard.chevron.compact.down" : "xmark")
                        .font(RipcordTheme.Typography.title).foregroundStyle(p.heading)
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .background(p.raised, in: Circle())
                }
                .accessibilityLabel(composing || naming ? "Dismiss keyboard" : "Done")
            }
            .buttonStyle(.plain)
            .dynamicTypeSize(...DynamicTypeSize.xLarge)
            .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.sm)
            .background(p.navigation)
        }

        private func sample(_ example: Example, @ViewBuilder content: () -> some View) -> some View {
            content()
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .simultaneousGesture(TapGesture().onEnded {
                    if section.examples(inCall: inCall).contains(example) { selection = example }
                })
                .overlay {
                    if selection == example {
                        Corners().stroke(p.heading, lineWidth: 2).padding(example == .mention ? 5 : -5)
                            .allowsHitTesting(false).accessibilityHidden(true)
                    }
                }
                .id(example)
        }

        private func panel(_ proxy: ScrollViewProxy) -> some View {
            VStack(spacing: RipcordTheme.Space.sm) {
                HStack {
                    Menu {
                        ForEach(section.examples(inCall: inCall), id: \.self) { example in
                            Button(example.rawValue) {
                                selection = example
                                proxy.scrollTo(example, anchor: .center)
                            }
                        }
                    } label: {
                        HStack(spacing: RipcordTheme.Space.xs) {
                            Text(selection.rawValue).font(RipcordTheme.Typography.title).foregroundStyle(p.heading)
                            Image(systemName: "chevron.up.chevron.down").font(RipcordTheme.Typography.section)
                                .foregroundStyle(p.secondary)
                        }
                        .frame(minHeight: RipcordTheme.Size.touch)
                    }
                    .accessibilityIdentifier("benchExample")
                    Spacer()
                    Button(action: reset) {
                        Image(systemName: "arrow.counterclockwise").font(RipcordTheme.Typography.title)
                            .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                    }
                    .accessibilityLabel("Reset examples")
                }
                HStack(spacing: 0) { states }.benchStrip()
                HStack(spacing: RipcordTheme.Space.lg) {
                    HStack(spacing: 0) {
                        ForEach([ColorScheme.light, .dark], id: \.self) { choice in
                            let light = choice == .light
                            Button { appearance = choice } label: {
                                Image(systemName: light ? "sun.max.fill" : "moon.fill").benchChoice(scheme == choice)
                            }
                            .accessibilityLabel(light ? "Light" : "Dark")
                            .accessibilityAddTraits(scheme == choice ? .isSelected : [])
                        }
                    }
                    .frame(width: 2 * RipcordTheme.Size.touch).benchStrip()
                    Image(systemName: "textformat.size").foregroundStyle(p.secondary).accessibilityHidden(true)
                    Slider(value: sizeIndex, in: 0...Double(DynamicTypeSize.allCases.count - 1), step: 1)
                        .accessibilityLabel("Text size").accessibilityValue(sizeLabel)
                    Text(sizeLabel).font(RipcordTheme.Typography.section).foregroundStyle(p.heading)
                        .frame(minWidth: 38, alignment: .trailing)
                }
            }
            .buttonStyle(.plain)
            .dynamicTypeSize(...DynamicTypeSize.xLarge)
            .padding(RipcordTheme.Space.lg)
            .background {
                UnevenRoundedRectangle(topLeadingRadius: RipcordTheme.Radius.home, topTrailingRadius: RipcordTheme.Radius.home)
                    .fill(p.dock).ignoresSafeArea(edges: .bottom)
            }
        }

        private var sizeIndex: Binding<Double> {
            Binding(get: { Double(DynamicTypeSize.allCases.firstIndex(of: textSize ?? systemSize)!) },
                    set: { textSize = DynamicTypeSize.allCases[Int($0)] })
        }

        private var sizeLabel: String {
            ["XS", "S", "M", "L", "XL", "XXL", "XXXL", "AX1", "AX2", "AX3", "AX4", "AX5"][Int(sizeIndex.wrappedValue)]
        }

        private func choice(_ label: String, _ selected: Bool, action: @escaping () -> Void) -> some View {
            Button(action: action) {
                Text(label).font(RipcordTheme.Typography.section).lineLimit(1).minimumScaleFactor(0.72)
                    .benchChoice(selected)
            }
            .accessibilityAddTraits(selected ? .isSelected : [])
        }
    }

    private extension Bench {
        @ViewBuilder var states: some View {
            switch selection {
            case .composer:
                choice("Empty", draft.isEmpty) { compose("") }
                choice("Draft", !draft.isEmpty && !sending && action == .send) { compose("See you at 8!") }
                choice("Sending", sending) { compose("See you at 8!", sending: true) }
                choice("Retry", action == .retry) { compose("See you at 8!", action: .retry) }
                choice("Editing", action == .save) { compose(reply.isEmpty ? "See you at 8!" : reply, action: .save) }
            case .reactions:
                choice("Neither", !eyes && !fire) { eyes = false; fire = false }
                choice("👀", eyes) { eyes.toggle() }
                choice("🔥", fire) { fire.toggle() }
            case .mention:
                choice("Original", !edited) { edited = false }
                choice("Edited", edited) { edited = true }
            case .attachments:
                choice("Ready", !downloading) { downloading = false }
                choice("Downloading", downloading) { downloading = true }
            case .dock, .call:
                choice("In call", inCall && !reconnecting && !cameraLive && !screenLive) {
                    inCall = true; reconnecting = false; cameraLive = false; screenLive = false
                }
                choice("Camera on", cameraLive) { inCall = true; reconnecting = false; cameraLive = true }
                choice("Screen live", screenLive) { inCall = true; reconnecting = false; screenLive = true }
                choice("Reconnecting", inCall && reconnecting) { inCall = true; reconnecting = true; cameraLive = false; screenLive = false }
                choice("Left", !inCall, action: leaveCall)
            case .channels:
                choice("Read", unread == 0) { unread = 0 }
                choice("Unread", unread == 2) { unread = 2 }
                choice("99+", unread > 99) { unread = 120 }
            case .faces:
                choice("Group", group) { showFaces(group: true) }
                choice("Pair", !group && !listenOnly) { showFaces(group: false) }
                choice("Listen only", listenOnly) { showFaces(group: false, listenOnly: true) }
            case .save:
                choice("Ready", canSave) { saving = false; name = saved == "River" ? "Maya" : "River" }
                choice("Saving", saving) { saving = true }
                choice("Disabled", !saving && !canSave) { saving = false; name = saved }
            case .name:
                choice("Filled", !name.isEmpty) { saving = false; name = "River" }
                choice("Empty", name.isEmpty) { saving = false; name = "" }
            case .error:
                choice("Connection", !validation) { validation = false }
                choice("Validation", validation) { validation = true }
            case .empty:
                choice("No members", !searching) { searching = false }
                choice("No results", searching) { searching = true }
            }
        }

        func compose(_ text: String, action: ChatComposer.Action = .send, sending: Bool = false) {
            draft = text
            self.action = action
            self.sending = sending
        }

        @ViewBuilder var messages: some View {
            let start = Calendar.current.date(bySettingHour: 19, minute: 38, second: 0, of: .now) ?? .now
            let ben = MemberAvatar(name: "Ben", userId: 3)
            MessageContent(id: 1, author: "Ben", avatar: ben, date: start, text: "Anyone up for a game tonight?") {}
            MessageContent(id: 2, author: "Ben", avatar: ben, date: start, text: "Thinking around 8.", grouped: true) {
                sample(.reactions) {
                    WrappingHStack {
                        ReactionButton(chip: ReactionChip(emoji: "👀", count: eyes ? 2 : 1, reacted: eyes)) { eyes.toggle() }
                        ReactionButton(chip: ReactionChip(emoji: "🔥", count: fire ? 2 : 1, reacted: fire)) { fire.toggle() }
                    }
                }
            }
            sample(.mention) {
                MessageContent(
                    id: 3, author: "Maya", avatar: MemberAvatar(name: "Maya", userId: 1), date: start.addingTimeInterval(180),
                    text: MessageText.attributed("<@2> did you finish the new map?", names: [2: "River"], emojis: [:]),
                    edited: edited, myId: 2
                ) {}
            }
            if !reply.isEmpty {
                MessageContent(
                    id: 4, author: "River", avatar: avatar, date: start.addingTimeInterval(360),
                    text: MessageText.attributed(reply, names: [1: "Maya", 2: "River", 3: "Ben"], emojis: [:]), myId: 2
                ) {}
            }
            sample(.composer) {
                ChatComposer(title: "#General Text", text: $draft, focused: $composing, action: action, canSubmit: !sending) {
                    reply = draft.trimmingCharacters(in: .whitespacesAndNewlines)
                    compose("")
                    composing = false
                }
                .onChange(of: draft) { _, text in if text.isEmpty { compose("") } }
            }
            .padding(.horizontal, RipcordTheme.Space.lg).padding(.top, RipcordTheme.Space.xl)
            MessageContent(id: 5, author: "Ben", avatar: ben, date: start.addingTimeInterval(420),
                           text: "Here’s the team logo and the map guide.") {
                sample(.attachments) {
                    VStack(alignment: .leading, spacing: RipcordTheme.Space.sm) {
                        RipcordMark(width: 128).attachmentImage()
                        FileCard(name: "Map guide.txt", size: 14200, downloading: downloading)
                        PreviewCard(preview: LinkPreview(url: "https://example.org", title: "Friday map rotation",
                                                        siteName: "Game night", description: "Vote for the next map.",
                                                        image: nil, video: false), imageURL: nil, chat: nil)
                    }
                }
            }
        }

        var navigation: some View {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                sample(.dock) {
                    VStack(spacing: 0) {
                        HomeHeader(tab: tab, server: "Game night", avatar: avatar, reconnecting: reconnecting, canSend: true,
                                   serverMenu: { showMembers = true },
                                   newMessage: { section = .messages; selection = .composer; composing = true }, inline: true)
                            .popover(isPresented: $showMembers) {
                                Text("Game night: Ben, Maya and River").padding().presentationCompactAdaptation(.popover)
                            }
                        HomeDock(selection: $tab, reconnecting: reconnecting, channelUnread: unread,
                                 directUnread: 103, call: inCall ? previewCall : nil)
                            .padding(RipcordTheme.Space.md).background(p.navigation)
                    }
                    .clipShape(RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
                }
                sample(.channels) {
                    VStack(alignment: .leading, spacing: 0) {
                        Text("Text Channels").font(RipcordTheme.Typography.section).foregroundStyle(p.heading)
                            .padding(RipcordTheme.Space.sm).accessibilityAddTraits(.isHeader)
                        ChannelRow(name: "General Text", kind: .text)
                            .background(p.selected, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
                            .accessibilityAddTraits(.isSelected)
                        ChannelRow(name: "game-night", kind: .text, isPrivate: true)
                        ChannelRow(name: "screenshots", kind: .text, unread: unread,
                                   preview: (MemberAvatar(name: "Maya", userId: 1, diameter: RipcordTheme.Size.previewAvatar),
                                             "That last shot was so close!"))
                        ChannelRow(name: "Lounge", kind: inCall ? .currentVoice : .voice)
                        VStack(spacing: 0) {
                            VoiceRosterRow(face: VoiceFace(id: 5, name: "Mara", audio: inCall ? .speaking : .quiet, cameraOn: true))
                            VoiceRosterRow(face: VoiceFace(id: 6, name: "Tess", audio: .muted, sharingAs: "Tess", mutedForMe: inCall))
                        }
                        .padding(.leading, RipcordTheme.Size.avatar)
                    }
                }
                NavigationLink { ConnectingView() } label: {
                    Label("Connecting screen", systemImage: "arrow.triangle.2.circlepath").frame(minHeight: RipcordTheme.Size.touch)
                }
                NavigationLink { AboutView() } label: {
                    Label("About Ripcord", systemImage: "info.circle").frame(minHeight: RipcordTheme.Size.touch)
                }
                .accessibilityIdentifier("benchAbout")
            }
            .font(RipcordTheme.Typography.navigation).padding(RipcordTheme.Space.lg)
        }

        func showFaces(group: Bool, listenOnly: Bool = false) {
            self.group = group
            self.listenOnly = listenOnly
            deafened = false
        }

        func leaveCall() {
            inCall = false
            speakerOn = true
            cameraLive = false
            screenLive = false
            reconnecting = false
            selection = section == .voice ? .call : .dock
        }

        var previewCall: VoiceBar {
            VoiceBar(
                channelName: "General Voice", reconnecting: reconnecting, micMuted: muted || deafened, deafened: deafened,
                speakerOn: speakerOn, stopCamera: cameraLive ? { cameraLive = false } : nil,
                broadcast: screenLive ? ScreenBroadcastBar(live: true) { screenLive = false } : nil,
                onOpen: {
                    section = .voice
                    selection = .faces
                },
                toggleSpeaker: { speakerOn.toggle() },
                toggleMute: listenOnly
                    ? nil
                    : {
                        muted = !(muted || deafened)
                        deafened = false
                    },
                toggleDeafen: { deafened.toggle() }, leave: leaveCall)
        }

        func voice(width: CGFloat) -> some View {
            let local: VoiceFace.Audio = deafened ? .deafened : listenOnly ? .listenOnly : muted ? .muted : .quiet
            let pair = [VoiceFace(id: 5, name: "Mara", audio: .speaking),
                        VoiceFace(id: 2, name: "River", mine: true, audio: local)]
            let others = [VoiceFace(id: 1, name: "Priya", audio: .deafened), VoiceFace(id: 6, name: "Tess", sharingAs: "Tess"),
                          VoiceFace(id: 3, name: "Kahurangi", audio: .muted), VoiceFace(id: 4, name: "Sam")]
            return VStack(spacing: RipcordTheme.Space.xl) {
                sample(.call) {
                    if inCall { previewCall.background(p.navigation) }
                    else { Button("Rejoin example") { inCall = true }.buttonStyle(PrimaryButtonStyle()) }
                }
                if inCall {
                    sample(.faces) {
                        VoiceFaces(faces: group ? pair + others : pair, width: width - 2 * RipcordTheme.Space.lg)
                    }
                }
                Text("Nothing is sent, recorded or saved.").font(RipcordTheme.Typography.caption).foregroundStyle(p.secondary)
            }
            .padding(RipcordTheme.Space.lg)
        }

        var canSave: Bool { !saving && !name.trimmingCharacters(in: .whitespaces).isEmpty && name != saved }

        var controls: some View {
            VStack(spacing: RipcordTheme.Space.lg) {
                VStack(spacing: RipcordTheme.Space.lg) {
                    sample(.name) {
                        CredentialField(title: "Display name", focused: naming) {
                            TextField("Display name", text: $name).focused($naming).submitLabel(.done)
                        }
                        .disabled(saving)
                    }
                    sample(.save) {
                        Button { saved = name; naming = false } label: {
                            HStack {
                                Text(saving ? "Saving…" : "Save name")
                                if saving { ProgressView() }
                            }
                        }
                        .buttonStyle(PrimaryButtonStyle()).disabled(!canSave)
                    }
                }
                .padding(20).background(p.raised, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(["Off", "On"], id: \.self) { status in
                        LabeledContent("Two-factor sign-in") { Text(status).foregroundStyle(p.secondary) }
                            .frame(minHeight: RipcordTheme.Size.touch)
                        Divider()
                    }
                    Button("Discard name changes", role: .destructive) { confirming = true }
                        .foregroundStyle(p.danger).frame(minHeight: RipcordTheme.Size.touch)
                        .disabled(saving || name == saved)
                        .confirmationDialog("Restore the name “\(saved)”?", isPresented: $confirming, titleVisibility: .visible) {
                            Button("Discard changes", role: .destructive) { name = saved }
                        }
                }
                .font(RipcordTheme.Typography.navigation).foregroundStyle(p.body)
                .padding(.horizontal, 20).padding(.vertical, RipcordTheme.Space.xs)
                .background(p.raised, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
                sample(.error) { ErrorBanner(message: validation ? "Enter a display name." : "Couldn’t connect to this server.") }
                sample(.empty) { MemberEmptyState(title: "No blocked members", search: searching ? "Maya" : "") }
            }
            .padding(RipcordTheme.Space.lg)
        }
    }

    private extension View {
        func benchStrip() -> some View {
            padding(.horizontal, 3).background(RipcordTheme.palette.navigation, in: RoundedRectangle(cornerRadius: 14))
        }

        func benchChoice(_ selected: Bool) -> some View {
            let p = RipcordTheme.palette
            return foregroundStyle(selected ? p.heading : p.secondary)
                .frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch - 6)
                .background(selected ? p.dock : .clear, in: RoundedRectangle(cornerRadius: 11))
                .padding(.vertical, 3)
                .contentShape(Rectangle())
        }
    }

    private struct Corners: Shape {
        func path(in rect: CGRect) -> Path {
            var path = Path()
            for x in [rect.minX, rect.maxX] {
                for y in [rect.minY, rect.maxY] {
                    path.move(to: CGPoint(x: x, y: y + (y == rect.minY ? 12 : -12)))
                    path.addArc(tangent1End: CGPoint(x: x, y: y),
                                tangent2End: CGPoint(x: rect.midX, y: y), radius: 4)
                    path.addLine(to: CGPoint(x: x + (x == rect.minX ? 12 : -12), y: y))
                }
            }
            return path
        }
    }
#endif
