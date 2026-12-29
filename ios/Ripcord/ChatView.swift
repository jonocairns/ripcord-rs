import PhotosUI
import QuickLook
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
    @EnvironmentObject private var notifications: PushNotifications
    @State private var deleting: Message?
    /// The message the reaction picker is open for.
    @State private var reactingTo: Message?
    /// The image or media attachment open full screen.
    @State private var viewing: FileRef?
    @State private var downloading: FileRef?
    @State private var previewFile: URL?
    @State private var showingMembers = false
    @State private var choosingPhoto = false
    @State private var photo: PhotosPickerItem?
    @State private var followingLatest = true
    @State private var jumpHeight: CGFloat = 0
    @State private var userScrolling = false
    @State private var bottomVisible = true
    @State private var detailsFrame = CGRect.zero
    @State private var channelTitleWidth: CGFloat = 0
    @State private var swiping = false
    @FocusState private var composing: Bool
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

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

    private var covered: Bool {
        showingMembers || reactingTo != nil || viewing != nil || previewFile != nil || choosingPhoto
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
        .background { RipcordTheme.palette.chat.ignoresSafeArea() }
        .overlay(alignment: .top) {
            if #available(iOS 26, *), let channel {
                PageHeader(chatSwipe: $swiping) { margin in
                    if let ids = channel.memberIds {
                        GeometryReader { bounds in
                            conversationLabel(channel, memberIds: ids, placement: .page)
                                .dynamicTypeSize(...DynamicTypeSize.xLarge)
                                .frame(width: detailsFrame.width)
                                .position(x: detailsFrame.midX, y: bounds.size.height / 2)
                        }
                        .ignoresSafeArea(edges: .horizontal)
                        .opacity(detailsFrame.isEmpty ? 0 : 1)
                        .accessibilityElement(children: .ignore).accessibilityHidden(true)
                    } else {
                        let inset = margin + RipcordTheme.Space.md
                        let buttons = CGFloat(actionCount) * RipcordTheme.Size.touch
                        channelTitle(channel)
                            .accessibilityElement(children: .ignore).accessibilityHidden(true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { channelTitleWidth = $0 }
                            .padding(.leading, inset + RipcordTheme.Size.touch)
                            .padding(.trailing, inset + buttons)
                            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                    }
                }
            }
        }
        .navigationTitle(destination.isDirect ? channel?.title ?? "" : "")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(RipcordTheme.palette.navigation, for: .navigationBar)
        .toolbarBackground(barVisibility, for: .navigationBar)
        .toolbar {
            if let channel, let ids = channel.memberIds {
                ToolbarItem(placement: .principal) {
                    Button { showingMembers = true } label: {
                        if #available(iOS 26, *) {
                            // UIKit shifts the title to make room for the trailing actions.
                            // Freeze its resting frame while the page itself is moving.
                            conversationLabel(channel, memberIds: ids, placement: .bar)
                                .dynamicTypeSize(...DynamicTypeSize.xLarge)
                                .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { frame in
                                    if !swiping { detailsFrame = frame }
                                }
                                .padding(.horizontal, RipcordTheme.Space.md)
                                .contentShape(Rectangle())
                        } else {
                            conversationLabel(channel, memberIds: ids)
                        }
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("\(channel.name), \(channel.topic ?? ""), Conversation details")
                    .accessibilityIdentifier("chatTitle")
                }
            } else if let channel {
                ToolbarItem(placement: .principal) { channelHeading(channel) }
            }
            if actionCount > 0 {
                ToolbarItem(placement: .topBarTrailing) { chatActions }
            }
        }
        .task(id: channel?.id) {
            if channel == nil {
                viewing = nil
                downloading = nil
                previewFile = nil
            }
            guard let chat = session.openChat(destination) else { return }
            self.chat = chat
            await chat.reload()
        }
        .onDisappear { session.closeChat(chat) }
        .onChange(of: covered, initial: true) { _, covered in
            notifications.visibleRoom = covered ? nil : destination
        }
        .task(id: readThrough) { [readThrough] in
            guard let readThrough else { return }
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled, self.readThrough == readThrough else { return }
            await chat?.markRead(through: readThrough)
        }
        .quickLookPreview($previewFile)
        .onChange(of: previewFile) { old, _ in
            if let old { try? FileManager.default.removeItem(at: old.deletingLastPathComponent()) }
        }
        .task(id: downloading?.id) {
            defer { downloading = nil }
            guard let file = downloading, let url = session.url(of: file), let client = session.client else { return }
            do {
                let download = try await ServerFiles.download(url, attachment: (client, file))
                defer { try? FileManager.default.removeItem(at: download) }
                try Task.checkCancellation()
                let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
                let name = (file.originalName as NSString).lastPathComponent
                guard !["", ".", "..", "/"].contains(name) else { throw URLError(.badURL) }
                let local = folder.appending(component: name)
                try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
                try FileManager.default.moveItem(at: download, to: local)
                previewFile = local
            } catch {
                if !Task.isCancelled { chat?.draft.errorMessage = "Could not download the file." }
            }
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
            if let file = viewing, let url = session.url(of: file), let client = session.client {
                if file.isPlayable {
                    AttachmentPlayer(client: client, file: file)
                } else {
                    ImageViewer(url: url, client: client, file: file)
                }
            }
        }
        .photosPicker(isPresented: $choosingPhoto, selection: $photo, matching: .images)
        .onChange(of: photo) { _, item in
            guard let item, let chat else { return }
            photo = nil
            Task { await chat.attach(item) }
        }
    }

    private var barVisibility: Visibility {
        if #available(iOS 26, *) { return .hidden }
        return .visible
    }

    private var actionCount: Int {
        (destination.isDirect ? 0 : 1) + (otherUnread > 0 ? 1 : 0) + (composing ? 1 : 0)
    }

    // Individual toolbar items add spacing that can push keyboard dismissal into More.
    private var chatActions: some View {
        HStack(spacing: 0) {
            if otherUnread > 0 {
                Button(action: showInbox) {
                    Image(systemName: "bubble.left.and.bubble.right")
                        .overlay(alignment: .topTrailing) {
                            Circle().fill(RipcordTheme.palette.heading).frame(width: 10, height: 10)
                                .overlay(Circle().stroke(RipcordTheme.palette.navigation, lineWidth: 2))
                                .offset(x: 3, y: -3)
                        }
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Direct messages, \(otherUnread) unread")
                .accessibilityHint("Opens the inbox")
                .accessibilityIdentifier("unreadDirects")
            }
            if !destination.isDirect {
                Button { showingMembers = true } label: {
                    Image(systemName: "person.2")
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Members")
                .accessibilityIdentifier("showMembers")
            }
            if composing {
                Button { composing = false } label: {
                    Image(systemName: "keyboard.chevron.compact.down")
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Dismiss keyboard")
                .accessibilityIdentifier("dismissKeyboard")
            }
        }
        .buttonStyle(.plain)
        .foregroundStyle(RipcordTheme.palette.secondary)
        .fixedSize()
    }

    private func channelTitle(_ channel: ChatRoom) -> some View {
        HStack(spacing: RipcordTheme.Space.sm) {
            Image(systemName: "number").foregroundStyle(RipcordTheme.palette.accent)
                .accessibilityHidden(true)
            Text(channel.name).foregroundStyle(RipcordTheme.palette.heading).lineLimit(1)
        }
        .font(RipcordTheme.Typography.title)
    }

    private func channelHeading(_ channel: ChatRoom) -> some View {
        Group {
            if #available(iOS 26, *) {
                // The bar receives long presses even though the page draws the title.
                Color.clear.frame(width: channelTitleWidth, height: RipcordTheme.Size.touch)
                    .contentShape(Rectangle())
            } else {
                channelTitle(channel)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(channel.name)
        .accessibilityShowsLargeContentViewer { Text(channel.title) }
        .accessibilityValue(channel.welcomeTopic ?? "")
        .accessibilityAddTraits(.isHeader)
        .accessibilityIdentifier("chatTitle")
    }

    private enum Placement { case page, bar, inline }

    private func conversationLabel(_ room: ChatRoom, memberIds: [Int64], placement: Placement = .inline) -> some View {
        HStack(spacing: RipcordTheme.Space.sm) {
            DirectAvatar(session: session, memberIds: memberIds, group: destination.isGroup)
                .scaleEffect(0.8).frame(width: 36, height: 36)
                .opacity(placement == .bar ? 0 : 1)
            VStack(alignment: .leading, spacing: 0) {
                Text(room.name).font(RipcordTheme.Typography.title).foregroundStyle(RipcordTheme.palette.heading)
                    .truncationMode(.middle)
                if let topic = room.topic {
                    Text(topic).font(RipcordTheme.Typography.timestamp).foregroundStyle(RipcordTheme.palette.secondary)
                }
            }
            .lineLimit(1)
            .opacity(placement == .bar ? 0 : 1)
            Image(systemName: "chevron.right").font(RipcordTheme.Typography.section)
                .foregroundStyle(RipcordTheme.palette.secondary)
                .opacity(placement == .page ? 0 : 1)
        }
        .frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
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
                    .padding(.horizontal, RipcordTheme.Space.messageInset)
                ForEach(Array(messages.enumerated()), id: \.element.id) { index, message in
                    row(
                        message, previous: index > 0 ? messages[index - 1] : nil,
                        directory: directory, canReact: canReact)
                }
                bottomMarker
            }
            .padding(.vertical, RipcordTheme.Space.lg)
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
        .overlay(alignment: .bottom) {
            if !followingLatest {
                Button {
                    followingLatest = true
                    withAnimation { proxy.scrollTo(Self.bottomId, anchor: .bottom) }
                } label: {
                    Label(
                        dynamicTypeSize.isAccessibilitySize ? "Latest" : "Jump to latest",
                        systemImage: "arrow.down"
                    )
                    .font(RipcordTheme.Typography.title).foregroundStyle(RipcordTheme.palette.accent)
                    .padding(.horizontal, RipcordTheme.Space.lg).frame(minHeight: RipcordTheme.Size.touch)
                    .background(.ultraThinMaterial, in: Capsule())
                    .overlay(Capsule().strokeBorder(RipcordTheme.palette.controlBorder))
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Jump to latest messages")
                .accessibilityIdentifier("jumpToLatest")
                .padding(.horizontal, RipcordTheme.Space.md).padding(.bottom, RipcordTheme.Space.sm)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { jumpHeight = $0 }
            }
        }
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
                .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
                .frame(maxWidth: .infinity).padding(.vertical, RipcordTheme.Space.md)
        } else if let chat, chat.list.loaded {
            if chat.list.hasOlder && chat.olderError != nil && !chat.loadingOlder {
                Button { loadOlder(chat, proxy: proxy) } label: {
                    Text("Try again").frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
                }
                .frame(maxWidth: .infinity)
                .accessibilityLabel("Load older messages again")
            } else if chat.list.hasOlder {
                let older = ProgressView().frame(maxWidth: .infinity).padding(.vertical, RipcordTheme.Space.md)
                    .accessibilityIdentifier("loadingOlder")
                if #available(iOS 18, *) {
                    older.onScrollVisibilityChange { visible in
                        if visible { loadOlder(chat, proxy: proxy) }
                    }
                } else {
                    Button { loadOlder(chat, proxy: proxy) } label: {
                        Text("Load older messages").frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
                    }
                    .frame(maxWidth: .infinity)
                    .disabled(chat.loadingOlder)
                }
            } else {
                VStack(alignment: .leading, spacing: RipcordTheme.Space.sm) {
                    Text(destination.isDirect ? channel.name : "Welcome to \(channel.title)")
                        .font(RipcordTheme.Typography.heading).foregroundStyle(RipcordTheme.palette.heading)
                        .lineLimit(destination.isDirect ? 2 : nil)
                    if destination.isGroup {
                        Text("This group starts fresh. Messages from other conversations aren’t shared here.")
                    } else if destination.isDirect {
                        Text(
                            channel.id == nil && canSend
                                ? "Send a message to start this conversation."
                                : "This is the start of your conversation."
                        )
                    } else if let topic = channel.welcomeTopic {
                        Text(topic)
                    }
                }
                .font(RipcordTheme.Typography.message).foregroundStyle(RipcordTheme.palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, RipcordTheme.Space.lg)
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("chatStart")
            }
        } else if let error = chat?.loadError {
            VStack(spacing: RipcordTheme.Space.md) {
                Label(error.message, systemImage: "wifi.exclamationmark")
                    .foregroundStyle(RipcordTheme.palette.danger)
                Button { Task { await chat?.reload() } } label: {
                    Text("Try again").frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
                }
            }
            .font(RipcordTheme.Typography.label)
            .frame(maxWidth: .infinity).padding(.vertical, RipcordTheme.Space.lg)
        } else {
            ProgressView().frame(maxWidth: .infinity).padding(.vertical, RipcordTheme.Space.lg)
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
            HStack(spacing: RipcordTheme.Space.sm) {
                Rectangle().fill(RipcordTheme.palette.rule).frame(height: 1)
                Text(message.date, format: .dateTime.month(.abbreviated).day())
                    .font(RipcordTheme.Typography.timestamp).foregroundStyle(RipcordTheme.palette.secondary)
                    .fixedSize()
                Rectangle().fill(RipcordTheme.palette.rule).frame(height: 1)
            }
            .padding(.horizontal, RipcordTheme.Space.messageInset)
            .padding(.top, RipcordTheme.Space.groupGap)
            .accessibilityHidden(true)
        }
        let avatar = MemberAvatar(
            name: session.directory.profileNames[message.userId] ?? name, userId: message.userId,
            imageURL: session.directory.byId[message.userId]?.avatar.flatMap(session.url(of:)))
        MessageContent(
            id: message.id, author: name, avatar: avatar, date: message.date, text: text,
            edited: message.updatedAt != nil, grouped: grouped, myId: directory.myId
        ) {
            extras(message, directory: directory, canReact: canReact)
        }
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
        // A last line behind the floating button isn't readable yet.
        let covered = followingLatest ? 0 : jumpHeight
        return Color.clear.frame(height: 1).accessibilityHidden(true)
            .onDisappear { visible.remove(id) }
            .onGeometryChange(for: Bool.self) { proxy in
                guard let viewport = proxy.bounds(of: .scrollView) else { return false }
                return viewport.minY <= 0 && viewport.maxY >= proxy.size.height + covered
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
            VStack(alignment: .leading, spacing: RipcordTheme.Space.sm) {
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
                    WrappingHStack {
                        ForEach(chips, id: \.emoji) { chip in
                            reaction(chip, message: message, directory: directory, canReact: canReact)
                        }
                    }
                }
            }
        }
    }

    /// Play media in the app. Quick Look receives only completed local downloads.
    @ViewBuilder private func attachment(_ file: FileRef) -> some View {
        if let url = session.url(of: file) {
            if file.mimeType.hasPrefix("image/") {
                Button {
                    viewing = file
                } label: {
                    Thumbnail(file: file, url: url, chat: chat)
                        .attachmentImage()
                }
                .buttonStyle(.plain)
                .accessibilityLabel(file.originalName)
                .accessibilityAddTraits(.isImage)
                .accessibilityHint("Opens the image")
                .accessibilityIdentifier("attachment-\(file.originalName)")
            } else {
                Button {
                    if file.isPlayable { viewing = file } else { downloading = file }
                } label: {
                    FileCard(name: file.originalName, size: file.size, playable: file.isPlayable,
                             downloading: downloading?.id == file.id)
                }
                .disabled(downloading != nil)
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
        let imageURL = chip.custom.flatMap { directory.emojis[$0.id] }.flatMap { session.url(of: $0.file) }
        return ReactionButton(chip: chip, imageURL: imageURL) {
            Task { await chat?.changeReaction(message.id, emoji: chip.emoji, removeOnly: removeOnly) }
        }
        // The server refuses reactions with a deleted custom emoji.
        .disabled(!enabled || chip.deleted(emojis: directory.emojis))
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
            if session.showsReconnectWarning {
                Label("Reconnecting…", systemImage: "arrow.triangle.2.circlepath")
                    .font(RipcordTheme.Typography.label)
                    .foregroundStyle(RipcordTheme.palette.danger)
                    .padding(.horizontal, RipcordTheme.Space.md).padding(.vertical, RipcordTheme.Space.sm)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RipcordTheme.palette.dangerSurface)
                    .accessibilityIdentifier("chatReconnecting")
            }
            if let line = chat?.typing.line(names: names, now: .now) {
                Text(line)
                    .font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.secondary)
                    .padding(.horizontal, RipcordTheme.Space.messageInset).padding(.top, RipcordTheme.Space.xs)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RipcordTheme.palette.chat)
                    .accessibilityIdentifier("typingIndicator")
            }
            if canSend, let chat {
                if chat.draft.editing != nil {
                    HStack(spacing: RipcordTheme.Space.sm) {
                        Label("Editing message", systemImage: "pencil")
                            .font(RipcordTheme.Typography.section).foregroundStyle(RipcordTheme.palette.secondary)
                        Spacer()
                        Button {
                            chat.draft.editing = nil
                        } label: {
                            Image(systemName: "xmark.circle.fill").foregroundStyle(RipcordTheme.palette.secondary)
                                .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                                .contentShape(Rectangle())
                        }
                        .accessibilityLabel("Cancel editing")
                        .accessibilityIdentifier("cancelEdit")
                    }
                    .padding(.horizontal, RipcordTheme.Space.messageInset)
                    .background(RipcordTheme.palette.chat)
                }
                composer(channel, chat: chat)
            } else if !canSend, let state = session.state {
                let restriction = destination.sendRestriction(in: state, directory: session.directory)
                HStack(spacing: RipcordTheme.Space.sm) {
                    Label(restriction.reason, systemImage: "lock")
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("readOnly")
                    if let peer = restriction.unblock {
                        Spacer(minLength: 0)
                        BlockButton(session: session, member: peer, blocked: true).fixedSize()
                    }
                }
                .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
                .padding(.horizontal, RipcordTheme.Space.messageInset).padding(.vertical, RipcordTheme.Space.sm)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RipcordTheme.palette.chat)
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
        let editing = draft.editing
        // Edits change the text alone.
        let pending = editing == nil ? draft.pending : []
        let uploading = editing == nil ? draft.uploading : 0
        let canAttach = !destination.isDirect && editing == nil && session.can(.uploadFiles, in: channel.id)
        return VStack(spacing: 0) {
            if composing, let participants = channel.memberIds {
                mentions(draft, participants: participants)
            }
            if !pending.isEmpty || uploading > 0 {
                pendingFiles(pending, uploading: uploading)
            }
            ChatComposer(
                title: channel.title, text: $draft.input, focused: $composing,
                action: draft.showRetry ? .retry : (editing == nil ? .send : .save),
                hasAttachments: !pending.isEmpty,
                canSubmit: !draft.sending && session.status == .connected && uploading == 0,
                attach: canAttach ? { choosingPhoto = true } : nil
            ) {
                Task {
                    if await chat.submit() { followingLatest = true }
                }
            }
            .onChange(of: draft.text) { old, new in
                // Typing in the draft, not loading an edit or clearing after a send.
                if editing == nil, !new.isEmpty, new != old { chat.typed() }
            }
            .padding(.horizontal, RipcordTheme.Space.md).padding(.vertical, RipcordTheme.Space.sm)
        }
        .background(RipcordTheme.palette.chat)
    }

    /// The photos uploaded for the next message, each with a remove button,
    /// and a spinner while more upload.
    private func pendingFiles(_ pending: [PendingFile], uploading: Int) -> some View {
        let p = RipcordTheme.palette
        let shape = RoundedRectangle(cornerRadius: RipcordTheme.Radius.control)
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: RipcordTheme.Space.sm) {
                ForEach(pending) { file in
                    ZStack(alignment: .topTrailing) {
                        Group {
                            if let preview = file.preview {
                                Image(uiImage: preview).resizable().scaledToFill()
                            } else {
                                Image(systemName: "doc").foregroundStyle(p.secondary)
                            }
                        }
                        .frame(width: 64, height: 64)
                        .background(p.raised)
                        .clipShape(shape)
                        .accessibilityElement()
                        .accessibilityLabel("Attached \(file.file.originalName)")
                        .accessibilityIdentifier("pendingFile")
                        Button {
                            chat?.removePending(file.id)
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .symbolRenderingMode(.palette)
                                .foregroundStyle(p.mediaInk, p.mediaScrim)
                                .font(RipcordTheme.Typography.heading)
                                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                                .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch,
                                       alignment: .topTrailing)
                                .contentShape(Rectangle())
                        }
                        .accessibilityLabel("Remove \(file.file.originalName)")
                        .accessibilityIdentifier("removePending")
                    }
                }
                if uploading > 0 {
                    ProgressView()
                        .frame(width: 64, height: 64)
                        .background(p.raised, in: shape)
                        .accessibilityLabel("Uploading")
                        .accessibilityIdentifier("uploading")
                }
            }
            .padding(.horizontal, RipcordTheme.Space.md).padding(.top, RipcordTheme.Space.sm)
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
                    HStack(spacing: RipcordTheme.Space.sm) {
                        ForEach(matches, id: \.id) { member in
                            Button {
                                draft.input = String(draft.input.dropLast(token.count)) + "<@\(member.id)> "
                            } label: {
                                Text("@\(member.name)")
                                    .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.mention)
                                    .padding(.horizontal, RipcordTheme.Space.md)
                                    .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                                    .background(RipcordTheme.palette.mentionTag,
                                                in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
                            }
                            .buttonStyle(.plain)
                        }
                    }.padding(.horizontal, RipcordTheme.Space.md)
                }
            }
        }
    }
}

extension ChatRoom {
    /// The default topics just repeat the name with the word “channel”.
    var welcomeTopic: String? {
        guard let topic = topic?.trimmingCharacters(in: .whitespacesAndNewlines), !topic.isEmpty else { return nil }
        let words = topic.lowercased().split(whereSeparator: \.isWhitespace)
        let nameWords = name.lowercased().split(whereSeparator: \.isWhitespace)
        if words == nameWords || words.filter({ $0 != "channel" }) == nameWords { return nil }
        return topic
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

extension View {
    func attachmentImage() -> some View {
        frame(minWidth: RipcordTheme.Size.touch, maxWidth: 260,
              minHeight: RipcordTheme.Size.touch, maxHeight: 220, alignment: .leading)
            .clipShape(RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
            .contentShape(Rectangle())
    }

    fileprivate func attachmentCard() -> some View {
        let shape = RoundedRectangle(cornerRadius: RipcordTheme.Radius.control)
        return padding(RipcordTheme.Space.md)
            .frame(maxWidth: 260, minHeight: RipcordTheme.Size.touch, alignment: .leading)
            .background(RipcordTheme.palette.raised, in: shape)
            .overlay(shape.strokeBorder(RipcordTheme.palette.controlBorder))
            .contentShape(Rectangle())
    }
}

struct FileCard: View {
    let name: String
    let size: Int64
    var playable = false
    var downloading = false

    var body: some View {
        HStack(spacing: RipcordTheme.Space.md) {
            if downloading { ProgressView() }
            Image(systemName: playable ? "play.circle" : "doc.text").font(RipcordTheme.Typography.heading)
                .foregroundStyle(RipcordTheme.palette.secondary).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                Text(name).font(RipcordTheme.Typography.label)
                    .foregroundStyle(RipcordTheme.palette.accent).lineLimit(1).truncationMode(.middle)
                Text(ByteCountFormatter.string(fromByteCount: size, countStyle: .file))
                    .font(RipcordTheme.Typography.timestamp).foregroundStyle(RipcordTheme.palette.secondary)
            }
            Spacer(minLength: 0)
        }
        .attachmentCard()
    }
}

struct PreviewCard: View {
    let preview: LinkPreview
    let imageURL: URL?
    let chat: ChatModel?
    @State private var loaded: UIImage?

    var body: some View {
        let image = loaded ?? imageURL.flatMap { chat?.cachedThumbnail(url: $0) }
        VStack(alignment: .leading, spacing: RipcordTheme.Space.md) {
            HStack(alignment: .top, spacing: RipcordTheme.Space.md) {
                VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                    if let site = preview.siteName {
                        Text(site).font(RipcordTheme.Typography.timestamp).foregroundStyle(RipcordTheme.palette.secondary)
                            .lineLimit(1)
                    }
                    Text(preview.title).font(RipcordTheme.Typography.title)
                        .foregroundStyle(RipcordTheme.palette.heading).lineLimit(2)
                    if let description = preview.description {
                        Text(description).font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.secondary)
                            .lineLimit(image == nil ? 4 : 2)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if let image, !preview.video {
                    Image(uiImage: image).resizable().scaledToFill()
                        .frame(width: 64, height: 64)
                        .clipShape(RoundedRectangle(cornerRadius: RipcordTheme.Radius.sm))
                }
            }
            if let image, preview.video {
                Color.clear.aspectRatio(16 / 9, contentMode: .fit)
                    .overlay { Image(uiImage: image).resizable().scaledToFill() }
                    .clipShape(RoundedRectangle(cornerRadius: RipcordTheme.Radius.sm))
                    .overlay {
                        Image(systemName: "play.fill").foregroundStyle(RipcordTheme.palette.mediaInk)
                            .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                            .background(RipcordTheme.palette.mediaScrim, in: Circle())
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
                RoundedRectangle(cornerRadius: RipcordTheme.Radius.control).fill(RipcordTheme.palette.raised)
                    .frame(width: 200, height: 150)
                    .overlay {
                        if failed {
                            Image(systemName: "photo").foregroundStyle(RipcordTheme.palette.secondary)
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
