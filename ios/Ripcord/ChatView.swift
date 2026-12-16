import PhotosUI
import SwiftUI

/// One chat for server channels, pairs (including empty drafts) and groups.
///
/// The latest message stays above the composer while the user follows it,
/// including as the keyboard moves. Scrolling up loads older pages and stops
/// following; "Jump to latest" returns.
struct ChatView: View {
    let session: SessionModel
    let destination: ChatDestination
    let open: (ChatDestination) -> Void
    let showInbox: () -> Void

    @State private var chat: ChatModel?
    @State private var next: ChatDestination?
    @State private var visible: Set<Int64> = []
    @Environment(\.scenePhase) private var scenePhase
    @State private var deleting: Message?
    /// The message the reaction picker is open for.
    @State private var reactingTo: Message?
    /// The image attachment open full screen.
    @State private var viewing: FileRef?
    @State private var showingMembers = false
    @State private var photo: PhotosPickerItem?
    @State private var followingLatest = true
    @State private var userScrolling = false
    @State private var bottomVisible = true
    @FocusState private var composing: Bool
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var avatarSize = 38
    @ScaledMetric(relativeTo: .body) private var composerIconSize = 17

    private var channel: ChatRoom? {
        session.state.flatMap { destination.room(in: $0, directory: session.directory) }
    }

    private var names: [Int64: String] {
        destination.isDirect ? session.directory.directNames : session.directory.profileNames
    }

    private var canSend: Bool {
        if case .peer(let id) = destination, channel?.id == nil {
            return session.client?.canSendDirect(peerId: id) == true
        }
        return session.can(.sendMessages, in: channel?.id)
    }

    private var otherUnread: Int64 {
        guard let state = session.state, state.supportsDirects else { return 0 }
        var unread = state.directUnread
        if let id = channel?.id { unread[id] = nil }
        return unread.values.reduce(0, +)
    }

    private var readThrough: Int64? {
        guard destination.isDirect, scenePhase == .active, session.status == .connected,
            !showingMembers, reactingTo == nil, deleting == nil, chat?.draft.errorMessage == nil,
            let id = chat?.channelId, let newest = visible.max(),
            let read = session.state?.readStates.first(where: { $0.channelId == id }),
            read.unreadCount > 0, read.lastReadMessageId.map({ $0 < newest }) ?? true
        else { return nil }
        return newest
    }

    var body: some View {
        Group {
            if let channel {
                ScrollViewReader { proxy in
                    let scroll = history(channel, directory: Directory(session.state, names: names), proxy: proxy)
                    if destination.isDirect {
                        // Keep the viewport used by the read markers entirely
                        // above the composer, including on iOS 17.
                        VStack(spacing: 0) {
                            scroll
                            bottomBar(channel, proxy: proxy)
                        }
                    } else {
                        scroll.safeAreaInset(edge: .bottom) { bottomBar(channel, proxy: proxy) }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background { RipcordTheme.background.ignoresSafeArea() }
        .navigationTitle(channel?.title ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(RipcordTheme.sidebar, for: .navigationBar)
        .toolbarBackground(.visible, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .principal) {
                if let channel, let ids = channel.memberIds {
                    conversationTitle(channel, memberIds: ids)
                } else if let channel {
                    VStack(spacing: 2) {
                        Label(channel.name, systemImage: "number")
                            .font(.headline).labelStyle(.titleAndIcon).lineLimit(1)
                        if let topic = channel.topic, !topic.isEmpty {
                            Text(topic).font(.caption2).foregroundStyle(RipcordTheme.muted)
                                .lineLimit(1)
                        }
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("chatTitle")
                }
            }
            if otherUnread > 0 {
                ToolbarItem(placement: .topBarTrailing) {
                    Button(action: showInbox) {
                        Image(systemName: "bubble.left.and.bubble.right")
                            .foregroundStyle(RipcordTheme.muted)
                            .overlay(alignment: .topTrailing) {
                                Circle().fill(RipcordTheme.accent).frame(width: 10, height: 10)
                                    .overlay(Circle().stroke(RipcordTheme.sidebar, lineWidth: 2))
                                    .offset(x: 3, y: -3)
                            }
                            .frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel("Direct messages, \(otherUnread) unread")
                    .accessibilityHint("Opens the inbox")
                    .accessibilityIdentifier("unreadDirects")
                }
            }
            if !destination.isDirect {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        showingMembers = true
                    } label: {
                        Image(systemName: "person.2")
                            .foregroundStyle(RipcordTheme.muted)
                            .frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel("Members")
                    .accessibilityIdentifier("showMembers")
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
        .task(id: channel?.id) {
            guard let chat = session.openChat(destination) else { return }
            self.chat = chat
            await chat.reload()
        }
        .onDisappear { session.closeChat(chat) }
        .task(id: readThrough) { [readThrough] in
            guard let readThrough else { return }
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled, self.readThrough == readThrough else { return }
            await chat?.markRead(through: readThrough)
        }
        .alert(
            "Something went wrong",
            isPresented: Binding(
                get: { chat?.draft.errorMessage != nil },
                set: { if !$0 { chat?.draft.errorMessage = nil } }),
            presenting: chat?.draft.errorMessage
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
        .sheet(
            isPresented: $showingMembers,
            onDismiss: {
                if let next { open(next) }
                next = nil
            }
        ) {
            MembersView(session: session, destination: destination) { target in
                next = target
                showingMembers = false
            }
        }
        .sheet(
            isPresented: Binding(get: { reactingTo != nil }, set: { if !$0 { reactingTo = nil } })
        ) {
            if let message = reactingTo {
                ReactionPicker(emojis: session.state?.emojis ?? [], url: session.url(of:)) { emoji in
                    Task { await chat?.changeReaction(message.id, emoji: emoji) }
                }
            }
        }
        .fullScreenCover(
            isPresented: Binding(get: { viewing != nil }, set: { if !$0 { viewing = nil } })
        ) {
            if let file = viewing, let url = session.url(of: file) {
                ImageViewer(url: url, name: file.originalName)
            }
        }
        .onChange(of: photo) { _, item in
            guard let item, let chat else { return }
            photo = nil
            Task { await chat.attach(item) }
        }
    }

    private func conversationTitle(_ room: ChatRoom, memberIds: [Int64]) -> some View {
        Button {
            showingMembers = true
        } label: {
            HStack(spacing: 6) {
                DirectAvatar(session: session, memberIds: memberIds, group: destination.isGroup)
                    .scaleEffect(0.8).frame(width: 36, height: 36)
                VStack(alignment: .leading, spacing: 1) {
                    Text(room.name).font(.headline).foregroundStyle(RipcordTheme.text)
                        .truncationMode(.middle)
                    if let topic = room.topic {
                        Text(topic).font(.caption).foregroundStyle(RipcordTheme.muted)
                    }
                }
                .lineLimit(1)
                Image(systemName: "chevron.right").font(.caption.bold()).foregroundStyle(RipcordTheme.muted)
            }
            .frame(minHeight: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(room.name), \(room.topic ?? ""), Conversation details")
        .accessibilityIdentifier("chatTitle")
    }

    // MARK: History

    private func history(_ channel: ChatRoom, directory: Directory, proxy: ScrollViewProxy)
        -> some View
    {
        let messages = chat?.list.messages ?? []
        let canReact = session.can(.reactToMessages, in: channel.id)
        chat?.prepareRendering(names: directory.names, emojis: directory.emojiNames)
        let scroll = ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                top(channel, proxy: proxy)
                ForEach(Array(messages.enumerated()), id: \.element.id) { index, message in
                    row(
                        message, previous: index > 0 ? messages[index - 1] : nil,
                        directory: directory, canReact: canReact)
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
        .onChange(of: messages.last?.id) { previous, _ in
            guard followingLatest else { return }
            if destination.isDirect && previous == nil {
                proxy.scrollTo(Self.bottomId, anchor: .bottom)
            } else {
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
    @ViewBuilder private func top(_ channel: ChatRoom, proxy: ScrollViewProxy) -> some View {
        if chat?.loadError == .unavailable || chat?.olderError == .unavailable {
            Text(MessageFailure.unavailable.message)
                .foregroundStyle(RipcordTheme.muted).frame(maxWidth: .infinity).padding(.vertical, 12)
        } else if let chat, chat.list.loaded {
            if chat.list.hasOlder && chat.olderError != nil && !chat.loadingOlder {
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
                    Text(destination.isDirect ? channel.name : "Welcome to \(channel.title)")
                        .font(.title2.weight(.bold))
                        .lineLimit(destination.isDirect ? 2 : nil)
                    if destination.isGroup {
                        Text("This group starts fresh. Messages from other conversations aren’t shared here.")
                            .font(.callout).foregroundStyle(RipcordTheme.muted)
                    } else if destination.isDirect {
                        Text(
                            channel.id == nil && canSend
                                ? "Send a message to start this conversation."
                                : "This is the start of your conversation."
                        )
                        .font(.callout).foregroundStyle(RipcordTheme.muted)
                    } else {
                        Text(
                            channel.topic.flatMap { $0.isEmpty ? nil : $0 }
                                ?? "This is the start of the channel."
                        )
                        .font(.callout).foregroundStyle(RipcordTheme.muted)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 20)
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("chatStart")
            }
        } else if let error = chat?.loadError {
            VStack(spacing: 12) {
                Label(error.message, systemImage: "wifi.exclamationmark")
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
            // The paging spinner can appear during initial layout, before
            // the first scroll to the bottom. Don't undo that scroll when
            // its page arrives. On iOS 17 paging is always a manual tap.
            if #available(iOS 18, *), destination.isDirect, followingLatest {
                proxy.scrollTo(Self.bottomId, anchor: .bottom)
            } else if let anchor {
                proxy.scrollTo(anchor, anchor: .top)
            }
        }
    }

    @ViewBuilder private func row(
        _ message: Message, previous: Message?, directory: Directory, canReact: Bool
    ) -> some View {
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
            name: session.directory.profileNames[message.userId] ?? name, userId: message.userId,
            imageURL: session.directory.byId[message.userId]?.avatar.flatMap(session.url(of:)))
        VStack(alignment: .leading, spacing: 6) {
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
                    // A message of attachments alone has no text.
                    if !message.content.isEmpty || message.updatedAt != nil {
                        Text(withEditedMark(text, message))
                            .font(.callout).lineSpacing(3)
                            .foregroundStyle(RipcordTheme.text)
                    }
                }
                if !dynamicTypeSize.isAccessibilitySize { Spacer(minLength: 0) }
            }
            .contentShape(Rectangle())
            .accessibilityElement(children: .combine)
            .accessibilityLabel(
                "\(name), \(message.date.formatted(date: .omitted, time: .shortened)): \(String(text.characters))\(message.updatedAt == nil ? "" : ", edited")"
            )
            .accessibilityIdentifier("message-\(message.id)")
            // Attachments and reactions are controls of their own, so they
            // stay out of the row's combined element.
            extras(message, directory: directory, canReact: canReact)
                .padding(
                    .leading, dynamicTypeSize.isAccessibilitySize ? 0 : min(avatarSize, 52) + 12)
        }
        .padding(.top, grouped ? 4 : 12)
        .overlay(alignment: .bottom) {
            if destination.isDirect { readMarker(message.id) }
        }
        .contentShape(Rectangle())
        .id(message.id)
        .contextMenu {
            menu(message, text: text, mine: message.userId == directory.myId, canReact: canReact)
        }
    }

    /// Track the end of each DM, not row creation: the stack lays out even
    /// offscreen rows. A tall message is read when its last line is visible.
    private func readMarker(_ id: Int64) -> some View {
        Color.clear.frame(height: 1).accessibilityHidden(true)
            .onDisappear { visible.remove(id) }
            .onGeometryChange(for: Bool.self) { proxy in
                guard let viewport = proxy.bounds(of: .scrollView) else { return false }
                return viewport.minY <= 0 && viewport.maxY >= proxy.size.height
            } action: { shown in
                if shown { visible.insert(id) } else { visible.remove(id) }
            }
    }

    /// A message's link preview, attachments, then reactions.
    @ViewBuilder private func extras(_ message: Message, directory: Directory, canReact: Bool)
        -> some View
    {
        let chips = ReactionChip.chips(message.reactions, me: directory.myId)
        if message.preview != nil || !message.files.isEmpty || !chips.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                if !destination.isDirect {
                    if let preview = message.preview, let url = URL(string: preview.url) {
                        let imageURL = preview.image.flatMap(session.url(path:))
                        Link(destination: url) {
                            PreviewCard(preview: preview, imageURL: imageURL, chat: chat).id(imageURL)
                        }
                        .accessibilityLabel([preview.title, preview.siteName].compactMap { $0 }.joined(separator: ", "))
                        .accessibilityIdentifier("preview-\(message.id)")
                    }
                    ForEach(message.files, id: \.id) { file in
                        attachment(file)
                    }
                }
                if !chips.isEmpty {
                    WrappingHStack(spacing: 6) {
                        ForEach(chips, id: \.emoji) { chip in
                            reaction(chip, message: message, directory: directory, canReact: canReact)
                        }
                    }
                }
            }
        }
    }

    /// An image as a thumbnail that opens full screen, or another file as a
    /// link with its name and size that opens it.
    @ViewBuilder private func attachment(_ file: FileRef) -> some View {
        if let url = session.url(of: file) {
            if file.mimeType.hasPrefix("image/") {
                Button {
                    viewing = file
                } label: {
                    Thumbnail(file: file, url: url, chat: chat)
                        .frame(maxWidth: 260, maxHeight: 220, alignment: .leading)
                        .clipShape(RoundedRectangle(cornerRadius: 10))
                }
                .buttonStyle(.plain)
                .accessibilityLabel(file.originalName)
                .accessibilityAddTraits(.isImage)
                .accessibilityHint("Opens the image")
                .accessibilityIdentifier("attachment-\(file.originalName)")
            } else {
                Link(destination: url) {
                    HStack(spacing: 10) {
                        Image(systemName: "doc.text").font(.title3)
                            .foregroundStyle(RipcordTheme.accent)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(file.originalName).font(.callout.weight(.medium))
                                .foregroundStyle(RipcordTheme.accent)
                                .lineLimit(1).truncationMode(.middle)
                            Text(ByteCountFormatter.string(fromByteCount: file.size, countStyle: .file))
                                .font(.caption).foregroundStyle(RipcordTheme.muted)
                        }
                        Spacer(minLength: 0)
                    }
                    .attachmentCard()
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("attachment-\(file.originalName)")
            }
        }
    }

    /// One emoji's reactions: the emoji, a custom one as its image, and how
    /// many, highlighted when the user is one of them. Tapping toggles the
    /// user's own.
    private func reaction(
        _ chip: ReactionChip, message: Message, directory: Directory, canReact: Bool
    ) -> some View {
        let removeOnly = chip.reacted && destination.isDirect && !destination.isGroup
        let enabled = canReact
            || (removeOnly && session.client?.canRetractPairReaction(channelId: message.channelId) == true)
        return Button {
            Task { await chat?.changeReaction(message.id, emoji: chip.emoji, removeOnly: removeOnly) }
        } label: {
            HStack(spacing: 4) {
                if let custom = chip.custom, let emoji = directory.emojis[custom.id] {
                    EmojiImage(url: session.url(of: emoji.file), size: 18)
                } else {
                    Text(chip.text).font(.callout)
                }
                Text("\(chip.count)").font(.caption.weight(.semibold)).monospacedDigit()
                    .foregroundStyle(chip.reacted ? RipcordTheme.accent : RipcordTheme.muted)
            }
            .padding(.horizontal, 9)
            .frame(minHeight: 30)
            .background(
                chip.reacted ? RipcordTheme.accent.opacity(0.15) : RipcordTheme.raised, in: Capsule()
            )
            .overlay(Capsule().stroke(chip.reacted ? RipcordTheme.accent : .clear, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        // The server refuses reactions with a deleted custom emoji.
        .disabled(!enabled || chip.deleted(emojis: directory.emojis))
        .accessibilityLabel("\(chip.text), \(chip.count)")
        .accessibilityAddTraits(chip.reacted ? .isSelected : [])
        .accessibilityIdentifier("reaction-\(chip.text)")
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

    @ViewBuilder private func menu(
        _ message: Message, text: AttributedString, mine: Bool, canReact: Bool
    ) -> some View {
        if canReact {
            Button("Add Reaction", systemImage: "face.smiling") {
                reactingTo = message
            }
        }
        if !message.content.isEmpty {
            Button("Copy Text", systemImage: "doc.on.doc") {
                UIPasteboard.general.string = String(text.characters)
            }
        }
        if !destination.isDirect, message.preview != nil,
            mine || session.can(.manageMessages, in: message.channelId)
        {
            Button("Remove Preview", systemImage: "xmark.rectangle") {
                Task { await chat?.removePreview(message.id) }
            }
        }
        if mine {
            if message.editable && canSend {
                Button("Edit", systemImage: "pencil") {
                    chat?.draft.editing = message
                    composing = true
                }
            }
            Button("Delete", systemImage: "trash", role: .destructive) {
                deleting = message
            }
        }
    }

    // MARK: Composer

    @ViewBuilder private func bottomBar(_ channel: ChatRoom, proxy: ScrollViewProxy) -> some View {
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
            if let line = chat?.typing.line(names: names, now: .now) {
                Text(line)
                    .font(.caption).foregroundStyle(RipcordTheme.muted)
                    .padding(.horizontal, 16).padding(.top, 4)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RipcordTheme.background)
                    .accessibilityIdentifier("typingIndicator")
            }
            if canSend, let chat {
                if chat.draft.editing != nil {
                    HStack {
                        Label("Editing message", systemImage: "pencil")
                            .font(.caption.weight(.semibold)).foregroundStyle(RipcordTheme.muted)
                        Spacer()
                        Button {
                            chat.draft.editing = nil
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
                composer(channel, chat: chat)
            } else if !canSend, let state = session.state {
                let restriction = destination.sendRestriction(in: state, directory: session.directory)
                HStack {
                    Label(restriction.reason, systemImage: "lock")
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("readOnly")
                    if let peer = restriction.unblock {
                        Spacer(minLength: 0)
                        BlockButton(session: session, member: peer, blocked: true).fixedSize()
                    }
                }
                .font(.callout).foregroundStyle(RipcordTheme.muted)
                .padding(.horizontal, 16).padding(.vertical, 8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RipcordTheme.background)
            }
        }
        .onGeometryChange(for: CGFloat.self) {
            $0.size.height
        } action: { _ in
            if followingLatest { proxy.scrollTo(Self.bottomId, anchor: .bottom) }
        }
    }

    private func composer(_ channel: ChatRoom, chat: ChatModel) -> some View {
        @Bindable var draft = chat.draft
        let text = draft.input.trimmingCharacters(in: .whitespacesAndNewlines)
        let editing = draft.editing
        // Edits change the text alone.
        let pending = editing == nil ? draft.pending : []
        let uploading = editing == nil ? draft.uploading : 0
        let canAttach = !destination.isDirect && editing == nil && session.can(.uploadFiles, in: channel.id)
        let iconSize = min(composerIconSize, 18)
        // As on desktop, a message waits for its uploads.
        let canSubmit =
            !draft.sending && session.status == .connected && uploading == 0
            && (!text.isEmpty || !pending.isEmpty)
        return VStack(spacing: 0) {
            if composing, let participants = channel.memberIds {
                mentions(draft, participants: participants)
            }
            if !pending.isEmpty || uploading > 0 {
                pendingFiles(pending, uploading: uploading)
            }
            HStack(alignment: .bottom, spacing: 4) {
                if canAttach {
                    PhotosPicker(selection: $photo, matching: .images) {
                        Image(systemName: "plus")
                            .font(.system(size: iconSize, weight: .semibold))
                            .foregroundStyle(RipcordTheme.muted)
                            .frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Attach a photo")
                    .accessibilityIdentifier("attachPhoto")
                }
                TextField(
                    "Message \(channel.title)", text: $draft.input,
                    prompt: Text(
                        dynamicTypeSize.isAccessibilitySize || (destination.isDirect && channel.title.count > 24)
                            ? "Message" : "Message \(channel.title)"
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
                .onChange(of: draft.text) { old, new in
                    // Typing in the draft, not loading a message to edit or
                    // clearing after a send.
                    if editing == nil, !new.isEmpty, new != old { chat.typed() }
                }
                Button {
                    Task {
                        if await chat.submit() { followingLatest = true }
                    }
                } label: {
                    Image(
                        systemName: draft.showRetry
                            ? "arrow.clockwise" : (editing == nil ? "arrow.up" : "checkmark")
                    )
                    .font(.system(size: min(composerIconSize, 18), weight: .semibold))
                    .foregroundStyle(canSubmit ? RipcordTheme.onAccent : RipcordTheme.muted)
                    .frame(width: 32, height: 32)
                    .background(canSubmit ? RipcordTheme.accent : RipcordTheme.raised, in: Circle())
                    .frame(width: 44, height: 44)
                }
                .buttonStyle(.plain)
                .disabled(!canSubmit)
                .accessibilityLabel(
                    draft.showRetry ? "Retry" : (editing == nil ? "Send message" : "Save edit")
                )
                .accessibilityIdentifier("sendMessage")
            }
            .padding(.leading, canAttach ? 2 : 14).padding(.trailing, 2)
            .background(RipcordTheme.surface, in: RoundedRectangle(cornerRadius: 18))
            .padding(.horizontal, 12).padding(.vertical, 8)
        }
        .background(RipcordTheme.background)
    }

    /// The photos uploaded for the next message, each with a remove button,
    /// and a spinner while more upload.
    private func pendingFiles(_ pending: [PendingFile], uploading: Int) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(pending) { file in
                    ZStack(alignment: .topTrailing) {
                        Group {
                            if let preview = file.preview {
                                Image(uiImage: preview).resizable().scaledToFill()
                            } else {
                                Image(systemName: "doc").foregroundStyle(RipcordTheme.muted)
                            }
                        }
                        .frame(width: 64, height: 64)
                        .background(RipcordTheme.raised)
                        .clipShape(RoundedRectangle(cornerRadius: 10))
                        .accessibilityElement()
                        .accessibilityLabel("Attached \(file.file.originalName)")
                        .accessibilityIdentifier("pendingFile")
                        Button {
                            chat?.removePending(file.id)
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .symbolRenderingMode(.palette)
                                .foregroundStyle(.white, .black.opacity(0.7))
                                .font(.title3)
                                .frame(width: 44, height: 44, alignment: .topTrailing)
                        }
                        .accessibilityLabel("Remove \(file.file.originalName)")
                        .accessibilityIdentifier("removePending")
                    }
                }
                if uploading > 0 {
                    ProgressView()
                        .frame(width: 64, height: 64)
                        .background(RipcordTheme.raised, in: RoundedRectangle(cornerRadius: 10))
                        .accessibilityLabel("Uploading")
                        .accessibilityIdentifier("uploading")
                }
            }
            .padding(.horizontal, 12).padding(.top, 8)
        }
    }

    @ViewBuilder private func mentions(_ draft: ChatDraft, participants: [Int64]) -> some View {
        if let token = draft.input.split(whereSeparator: \.isWhitespace).last,
            token.hasPrefix("@"), draft.input.hasSuffix(String(token)), let state = session.state
        {
            let query = String(token.dropFirst())
            let matches = participants.compactMap { session.directory.byId[$0] }.filter {
                !$0.banned && $0.id != state.me.id
                    && (query.isEmpty || $0.name.localizedCaseInsensitiveContains(query))
            }
            if !matches.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack {
                        ForEach(matches, id: \.id) { member in
                            Button("@\(member.name)") {
                                draft.input = String(draft.input.dropLast(token.count)) + "<@\(member.id)> "
                            }.buttonStyle(.bordered)
                        }
                    }.padding(.horizontal)
                }
            }
        }
    }
}

/// What a message row looks up by id: authors and custom emoji.
private struct Directory {
    var myId: Int64?
    let names: [Int64: String]
    var emojis: [Int64: Emoji] = [:]
    var emojiNames: [Int64: String] = [:]

    init(_ state: ClientState?, names: [Int64: String]) {
        self.names = names
        guard let state else { return }
        myId = state.me.id
        emojis = Dictionary(state.emojis.map { ($0.id, $0) }) { first, _ in first }
        emojiNames = emojis.mapValues(\.name)
    }

    func name(_ userId: Int64) -> String {
        names[userId] ?? "Deleted user"
    }
}

private extension View {
    func attachmentCard() -> some View {
        padding(10)
            .frame(maxWidth: 260, alignment: .leading)
            .background(RipcordTheme.surface, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(RipcordTheme.border.opacity(0.5)))
            .contentShape(Rectangle())
    }
}

private struct PreviewCard: View {
    let preview: LinkPreview
    let imageURL: URL?
    let chat: ChatModel?
    @State private var loaded: UIImage?

    var body: some View {
        let image = loaded ?? imageURL.flatMap { chat?.cachedThumbnail(url: $0) }
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    if let site = preview.siteName {
                        Text(site).font(.caption).foregroundStyle(RipcordTheme.muted)
                            .lineLimit(1).padding(.bottom, 2)
                    }
                    Text(preview.title).font(.subheadline.weight(.semibold))
                        .foregroundStyle(RipcordTheme.text).lineLimit(2)
                    if let description = preview.description {
                        Text(description).font(.footnote).foregroundStyle(RipcordTheme.muted)
                            .lineLimit(image == nil ? 4 : 2)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if let image, !preview.video {
                    Image(uiImage: image).resizable().scaledToFill()
                        .frame(width: 64, height: 64)
                        .clipShape(RoundedRectangle(cornerRadius: 4))
                }
            }
            if let image, preview.video {
                Color.clear.aspectRatio(16 / 9, contentMode: .fit)
                    .overlay { Image(uiImage: image).resizable().scaledToFill() }
                    .clipShape(RoundedRectangle(cornerRadius: 4))
                    .overlay {
                        Image(systemName: "play.fill").foregroundStyle(.white)
                            .frame(width: 52, height: 37)
                            .background(Color(red: 1, green: 0, blue: 0.2), in: RoundedRectangle(cornerRadius: 10))
                    }
            }
        }
        .multilineTextAlignment(.leading)
        .attachmentCard()
        .task {
            if let imageURL, loaded == nil { loaded = await chat?.thumbnail(url: imageURL) }
        }
    }
}

/// An image attachment's thumbnail, decoded small and cached by the chat, or
/// a placeholder while it loads or when it cannot.
private struct Thumbnail: View {
    let file: FileRef
    let url: URL
    let chat: ChatModel?
    @State private var image: UIImage?
    @State private var failed = false

    var body: some View {
        Group {
            if let image = image ?? chat?.cachedThumbnail(of: file, url: url) {
                Image(uiImage: image).resizable().scaledToFit()
            } else {
                RoundedRectangle(cornerRadius: 10).fill(RipcordTheme.raised)
                    .frame(width: 200, height: 150)
                    .overlay {
                        if failed {
                            Image(systemName: "photo").foregroundStyle(RipcordTheme.muted)
                        } else {
                            ProgressView()
                        }
                    }
            }
        }
        .task(id: file.id) {
            guard image == nil, let chat else { return }
            image = await chat.thumbnail(of: file, url: url)
            failed = image == nil
        }
    }
}
