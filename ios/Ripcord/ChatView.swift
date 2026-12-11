import SwiftUI

/// A text channel's chat, opened by channel id. It reads the channel from the
/// session's state, so renames and topic changes show at once.
///
/// The latest message stays above the composer while the user follows it,
/// including as the keyboard moves. Scrolling up loads older pages and stops
/// following; "Jump to latest" returns.
struct ChatView: View {
    let session: SessionModel
    let channelId: Int64

    @State private var chat: ChatModel?
    @State private var draft = ""
    @State private var editing: Message?
    @State private var deleting: Message?
    @State private var sending = false
    @State private var followingLatest = true
    @State private var userScrolling = false
    @State private var bottomVisible = true
    @FocusState private var composing: Bool
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var avatarSize = 38
    @ScaledMetric(relativeTo: .body) private var composerIconSize = 17

    private var channel: Channel? {
        session.state?.channels.first { $0.id == channelId }
    }

    var body: some View {
        Group {
            if let channel {
                ScrollViewReader { proxy in
                    history(channel, directory: Directory(session.state), proxy: proxy)
                        .safeAreaInset(edge: .bottom) { bottomBar(channel, proxy: proxy) }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background { RipcordTheme.background.ignoresSafeArea() }
        .navigationTitle(channel.map { "#\($0.name)" } ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(RipcordTheme.sidebar, for: .navigationBar)
        .toolbarBackground(.visible, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .principal) {
                if let channel {
                    VStack(spacing: 2) {
                        Label(channel.name, systemImage: "number")
                            .font(.headline).labelStyle(.titleAndIcon)
                        if let topic = channel.topic, !topic.isEmpty {
                            Text(topic).font(.caption2).foregroundStyle(RipcordTheme.muted)
                                .lineLimit(1)
                        }
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("chatTitle")
                }
            }
            if composing {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        composing = false
                    } label: {
                        Image(systemName: "keyboard.chevron.compact.down")
                            .foregroundStyle(RipcordTheme.muted)
                            .frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel("Dismiss keyboard")
                    .accessibilityIdentifier("dismissKeyboard")
                }
            }
        }
        .task(id: channelId) {
            guard let chat = session.openChat(channelId: channelId) else { return }
            self.chat = chat
            await chat.reload()
        }
        .alert(
            "Something went wrong",
            isPresented: Binding(
                get: { chat?.errorMessage != nil },
                set: { if !$0 { chat?.errorMessage = nil } }),
            presenting: chat?.errorMessage
        ) { _ in
            Button("OK", role: .cancel) {}
        } message: { message in
            Text(message)
        }
        .confirmationDialog(
            "Delete this message?",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            titleVisibility: .visible,
            presenting: deleting
        ) { message in
            Button("Delete", role: .destructive) {
                Task { await chat?.delete(message.id) }
            }
        }
    }

    // MARK: History

    private func history(_ channel: Channel, directory: Directory, proxy: ScrollViewProxy)
        -> some View
    {
        let messages = chat?.list.messages ?? []
        chat?.prepareRendering(names: directory.names, emojis: directory.emojiNames)
        let scroll = ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                top(channel, proxy: proxy)
                ForEach(Array(messages.enumerated()), id: \.element.id) { index, message in
                    row(message, previous: index > 0 ? messages[index - 1] : nil, directory: directory)
                }
                bottomMarker
            }
            .padding()
        }
        .scrollDismissesKeyboard(.interactively)
        .defaultScrollAnchor(.bottom)

        return Group {
            if #available(iOS 18, *) {
                scroll
                    .defaultScrollAnchor(followingLatest ? .bottom : nil, for: .sizeChanges)
                    .onScrollPhaseChange { _, phase in
                        let wasUserScrolling = userScrolling
                        userScrolling = phase == .interacting || phase == .decelerating
                        if userScrolling || (wasUserScrolling && phase == .idle) {
                            followingLatest = bottomVisible
                        }
                    }
                    .onScrollGeometryChange(for: CGFloat.self) {
                        $0.contentInsets.bottom
                    } action: { _, _ in
                        if followingLatest { proxy.scrollTo(Self.bottomId, anchor: .bottom) }
                    }
            } else {
                scroll
            }
        }
        .onChange(of: messages.last?.id) { _, _ in
            if followingLatest {
                withAnimation { proxy.scrollTo(Self.bottomId, anchor: .bottom) }
            }
        }
        .onChange(of: composing) { _, _ in
            if followingLatest { proxy.scrollTo(Self.bottomId, anchor: .bottom) }
        }
        .onReceive(
            NotificationCenter.default.publisher(for: UIResponder.keyboardDidChangeFrameNotification)
        ) { _ in
            if followingLatest { proxy.scrollTo(Self.bottomId, anchor: .bottom) }
        }
        .clipped()
    }

    private static let bottomId = "chatBottom"

    /// Marks the end of the history, to scroll to and to tell whether the
    /// user still sees the latest message.
    @ViewBuilder private var bottomMarker: some View {
        if #available(iOS 18, *) {
            Color.clear.frame(height: 1).id(Self.bottomId).accessibilityHidden(true)
                .onScrollVisibilityChange { visible in
                    bottomVisible = visible
                    if userScrolling { followingLatest = visible }
                }
        } else {
            Color.clear.frame(height: 1).id(Self.bottomId).accessibilityHidden(true)
        }
    }

    /// Above the history: a spinner while it loads, the next older page
    /// loading as it scrolls into view, or the channel's welcome once the
    /// first message is loaded.
    @ViewBuilder private func top(_ channel: Channel, proxy: ScrollViewProxy) -> some View {
        if let chat, chat.list.loaded {
            if chat.list.hasOlder && chat.olderFailed && !chat.loadingOlder {
                Button("Try again") { loadOlder(chat, proxy: proxy) }
                    .frame(maxWidth: .infinity).padding(.vertical, 12)
                    .accessibilityLabel("Load older messages again")
            } else if chat.list.hasOlder {
                let older = ProgressView().frame(maxWidth: .infinity).padding(.vertical, 12)
                    .accessibilityIdentifier("loadingOlder")
                if #available(iOS 18, *) {
                    older.onScrollVisibilityChange { visible in
                        if visible { loadOlder(chat, proxy: proxy) }
                    }
                } else {
                    Button("Load older messages") { loadOlder(chat, proxy: proxy) }
                        .frame(maxWidth: .infinity).padding(.vertical, 12)
                        .disabled(chat.loadingOlder)
                }
            } else {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Welcome to #\(channel.name)").font(.title2.weight(.bold))
                    Text(channel.topic.flatMap { $0.isEmpty ? nil : $0 } ?? "This is the start of the channel.")
                        .font(.callout).foregroundStyle(RipcordTheme.muted)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 20)
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("chatStart")
            }
        } else if let error = chat?.loadError {
            VStack(spacing: 12) {
                Label(error, systemImage: "wifi.exclamationmark")
                    .foregroundStyle(RipcordTheme.danger)
                Button("Try again") { Task { await chat?.reload() } }
            }
            .frame(maxWidth: .infinity).padding(.vertical, 20)
        } else {
            ProgressView().frame(maxWidth: .infinity).padding(.vertical, 20)
        }
    }

    /// Loads the next older page, then scrolls back to the message that was
    /// on top, so the history does not jump.
    private func loadOlder(_ chat: ChatModel, proxy: ScrollViewProxy) {
        guard !chat.loadingOlder else { return }
        let anchor = chat.list.messages.first?.id
        Task {
            await chat.loadOlder()
            if let anchor { proxy.scrollTo(anchor, anchor: .top) }
        }
    }

    @ViewBuilder private func row(_ message: Message, previous: Message?, directory: Directory)
        -> some View
    {
        let name = directory.name(message.userId)
        let newDay = previous.map { !Calendar.current.isDate($0.date, inSameDayAs: message.date) } ?? true
        let grouped =
            !newDay
            && previous.map { $0.userId == message.userId && message.createdAt - $0.createdAt < 300_000 }
                ?? false
        let text = chat?.text(of: message) ?? AttributedString(message.content)
        if newDay {
            HStack {
                Rectangle().fill(RipcordTheme.border).frame(height: 1)
                Text(message.date, format: .dateTime.month(.abbreviated).day())
                    .font(.caption.weight(.medium)).foregroundStyle(RipcordTheme.muted)
                    .fixedSize()
                Rectangle().fill(RipcordTheme.border).frame(height: 1)
            }
            .padding(.vertical, 14)
            .accessibilityHidden(true)
        }
        let layout =
            dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 5))
            : AnyLayout(HStackLayout(alignment: .top, spacing: 12))
        let avatar = MemberAvatar(
            name: name, userId: message.userId,
            imageURL: directory.members[message.userId]?.avatar.flatMap(session.url(of:)))
        layout {
            if dynamicTypeSize.isAccessibilitySize {
                if !grouped {
                    HStack(spacing: 12) {
                        avatar
                        author(name, message)
                    }
                }
            } else if !grouped {
                avatar
            } else {
                Color.clear.frame(width: avatarSize, height: 1).accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 5) {
                if !grouped && !dynamicTypeSize.isAccessibilitySize {
                    author(name, message)
                }
                Text(withEditedMark(text, message))
                    .font(.callout).lineSpacing(3)
                    .foregroundStyle(RipcordTheme.text)
            }
            if !dynamicTypeSize.isAccessibilitySize { Spacer(minLength: 0) }
        }
        .padding(.top, grouped ? 4 : 12)
        .contentShape(Rectangle())
        .id(message.id)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(
            "\(name), \(message.date.formatted(date: .omitted, time: .shortened)): \(String(text.characters))\(message.updatedAt == nil ? "" : ", edited")"
        )
        .accessibilityIdentifier("message-\(message.id)")
        .contextMenu { menu(message, text: text, mine: message.userId == directory.myId) }
    }

    private func author(_ name: String, _ message: Message) -> some View {
        let layout =
            dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 3))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
        return layout {
            Text(name).font(.callout.weight(.semibold))
            Text(message.date, style: .time).font(.caption2).foregroundStyle(RipcordTheme.muted)
        }
    }

    private func withEditedMark(_ text: AttributedString, _ message: Message) -> AttributedString {
        guard message.updatedAt != nil else { return text }
        var mark = AttributedString(" (edited)")
        mark.swiftUI.font = .caption2
        mark.swiftUI.foregroundColor = RipcordTheme.muted
        return text + mark
    }

    @ViewBuilder private func menu(_ message: Message, text: AttributedString, mine: Bool) -> some View {
        Button("Copy Text", systemImage: "doc.on.doc") {
            UIPasteboard.general.string = String(text.characters)
        }
        if mine {
            if message.editable {
                Button("Edit", systemImage: "pencil") {
                    editing = message
                    draft = message.content
                    composing = true
                }
            }
            Button("Delete", systemImage: "trash", role: .destructive) {
                deleting = message
            }
        }
    }

    // MARK: Composer

    @ViewBuilder private func bottomBar(_ channel: Channel, proxy: ScrollViewProxy) -> some View {
        VStack(spacing: 0) {
            if session.status == .reconnecting {
                Label("Reconnecting…", systemImage: "arrow.triangle.2.circlepath")
                    .font(.callout.weight(.medium))
                    .foregroundStyle(RipcordTheme.danger)
                    .padding(.horizontal, 12).padding(.vertical, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RipcordTheme.dangerSurface)
                    .accessibilityIdentifier("chatReconnecting")
            }
            if !followingLatest {
                Button {
                    followingLatest = true
                    withAnimation { proxy.scrollTo(Self.bottomId, anchor: .bottom) }
                } label: {
                    Label(
                        dynamicTypeSize.isAccessibilitySize ? "Latest" : "Jump to latest",
                        systemImage: "arrow.down"
                    )
                    .font(.callout.weight(.semibold)).foregroundStyle(RipcordTheme.accent)
                    .padding(.horizontal, 14).frame(minHeight: 44)
                    .background(RipcordTheme.raised, in: Capsule())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Jump to latest messages")
                .accessibilityIdentifier("jumpToLatest")
                .padding(.horizontal, 12).padding(.vertical, 6)
            }
            if session.canSend(in: channel.id) {
                if editing != nil {
                    HStack {
                        Label("Editing message", systemImage: "pencil")
                            .font(.caption.weight(.semibold)).foregroundStyle(RipcordTheme.muted)
                        Spacer()
                        Button {
                            self.editing = nil
                            draft = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill").foregroundStyle(RipcordTheme.muted)
                                .frame(minWidth: 44, minHeight: 32)
                        }
                        .accessibilityLabel("Cancel editing")
                        .accessibilityIdentifier("cancelEdit")
                    }
                    .padding(.leading, 16).padding(.top, 6)
                    .background(RipcordTheme.background)
                }
                composer(channel)
            } else {
                Label(
                    "You don't have permission to send messages in this channel.",
                    systemImage: "lock")
                    .font(.callout).foregroundStyle(RipcordTheme.muted)
                    .padding(16)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RipcordTheme.background)
                    .accessibilityIdentifier("readOnly")
            }
        }
        .onGeometryChange(for: CGFloat.self) {
            $0.size.height
        } action: { _ in
            if followingLatest { proxy.scrollTo(Self.bottomId, anchor: .bottom) }
        }
    }

    private func composer(_ channel: Channel) -> some View {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        let canSubmit =
            !sending && chat != nil && session.status == .connected && !text.isEmpty
        return HStack(alignment: .bottom, spacing: 4) {
            TextField(
                "Message #\(channel.name)", text: $draft,
                prompt: Text(
                    dynamicTypeSize.isAccessibilitySize ? "Message" : "Message #\(channel.name)"
                )
                .foregroundColor(RipcordTheme.muted),
                axis: .vertical
            )
            .lineLimit(1...5)
            .font(.body)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.vertical, 8)
            .frame(minHeight: 44)
            .focused($composing)
            .accessibilityIdentifier("messageInput")
            Button {
                submit(text)
            } label: {
                Image(systemName: editing == nil ? "arrow.up" : "checkmark")
                    .font(.system(size: min(composerIconSize, 18), weight: .semibold))
                    .foregroundStyle(canSubmit ? RipcordTheme.onAccent : RipcordTheme.muted)
                    .frame(width: 32, height: 32)
                    .background(canSubmit ? RipcordTheme.accent : RipcordTheme.raised, in: Circle())
                    .frame(width: 44, height: 44)
            }
            .buttonStyle(.plain)
            .disabled(!canSubmit)
            .accessibilityLabel(editing == nil ? "Send message" : "Save edit")
            .accessibilityIdentifier("sendMessage")
        }
        .padding(.leading, 14).padding(.trailing, 2)
        .background(RipcordTheme.surface, in: RoundedRectangle(cornerRadius: 18))
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(RipcordTheme.background)
    }

    /// Sends the draft, or saves it over the message being edited. The draft
    /// clears only if it did not change meanwhile.
    private func submit(_ text: String) {
        guard let chat else { return }
        let sent = draft
        let target = editing
        sending = true
        Task {
            defer { sending = false }
            let done: Bool
            if let target {
                done = await chat.edit(target.id, content: text)
                if done, editing?.id == target.id { editing = nil }
            } else {
                done = await chat.send(text)
                if done { followingLatest = true }
            }
            if done, draft == sent { draft = "" }
        }
    }
}

/// What a message row looks up by id: authors and custom emoji.
private struct Directory {
    var myId: Int64?
    var members: [Int64: Member] = [:]
    var names: [Int64: String] = [:]
    var emojiNames: [Int64: String] = [:]

    init(_ state: ClientState?) {
        guard let state else { return }
        myId = state.me.id
        members = Dictionary(state.members.map { ($0.id, $0) }) { first, _ in first }
        names = members.mapValues(\.name)
        emojiNames = Dictionary(state.emojis.map { ($0.id, $0.name) }) { first, _ in first }
    }

    func name(_ userId: Int64) -> String {
        names[userId] ?? "Deleted user"
    }
}
