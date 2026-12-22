import SwiftUI

/// The server's channels by category, with unread counts and who is in each
/// voice channel. Text channels open their chat and voice channels their
/// call. The voice bar stays under every screen while in a call.
struct ChannelListView: View {
    private enum Sheet: Identifiable {
        case picker, members, blocked, settings
        #if DEBUG
            case componentLibrary
        #endif
        var id: Self { self }
    }

    let session: SessionModel
    @State private var path: [ChatDestination] = []
    @State private var sheet: Sheet?
    @State private var inboxOpen = true
    @State private var showAll = false
    @State private var revealInbox = false
    @State private var noticesDismissed = false
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var seatSize = RipcordTheme.Size.avatar * 0.6

    /// Channels without a category first, then each category in order, each
    /// with its channels in order. Empty categories stay, as on desktop.
    private var sections: [(category: Category?, channels: [Channel])] {
        guard let state = session.state else { return [] }
        let byCategory = Dictionary(grouping: state.channels, by: \.categoryId)
        var sections: [(category: Category?, channels: [Channel])] = []
        if let loose = byCategory[nil], !loose.isEmpty {
            sections.append((category: nil, channels: loose))
        }
        for category in state.categories {
            sections.append((category: category, channels: byCategory[category.id] ?? []))
        }
        return sections
    }

    var body: some View {
        // A safe-area inset on the stack can cover the destination's own composer inset.
        VStack(spacing: 0) {
            navigation
            voiceBar
        }
    }

    private var channelList: some View {
        ScrollViewReader { scroll in
            ScrollView {
                VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                    if !noticesDismissed, let notices = session.state?.me.resetNotices, !notices.isEmpty {
                        HStack(alignment: .top) {
                            Text(notices.joined(separator: "\n"))
                                .foregroundStyle(RipcordTheme.palette.heading)
                            Spacer()
                            Button("Dismiss", systemImage: "xmark") { noticesDismissed = true }
                                .labelStyle(.iconOnly)
                        }
                    }
                    if session.showsReconnectWarning {
                        Label("Reconnecting…", systemImage: "arrow.triangle.2.circlepath")
                            .font(RipcordTheme.Typography.label)
                            .foregroundStyle(RipcordTheme.palette.danger)
                            .padding(RipcordTheme.Space.md)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(RipcordTheme.palette.dangerSurface,
                                        in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
                            .accessibilityIdentifier("reconnecting")
                    }
                    if session.state?.channels.isEmpty == true {
                        Text("No channels available.")
                            .font(RipcordTheme.Typography.caption)
                            .foregroundStyle(RipcordTheme.palette.secondary)
                            .padding(.horizontal, RipcordTheme.Space.sm)
                    }
                    ForEach(sections, id: \.category?.id) { section in
                        VStack(alignment: .leading, spacing: 0) {
                            if let category = section.category {
                                Text(category.name)
                                    .font(RipcordTheme.Typography.section)
                                    .foregroundStyle(RipcordTheme.palette.secondary)
                                    .padding(.top, RipcordTheme.Space.sm)
                                    .padding(.horizontal, RipcordTheme.Space.sm)
                                    .accessibilityAddTraits(.isHeader)
                            }
                            ForEach(section.channels, id: \.id) { channel in
                                row(channel)
                            }
                        }
                    }
                    if let state = session.state, state.supportsDirects {
                        inbox(state).id("inbox")
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, RipcordTheme.Space.lg)
                .padding(.top, RipcordTheme.Space.sm)
                .padding(.bottom, RipcordTheme.Space.lg)
            }
            .onAppear {
                // Only the unread shortcut moves the list. Back keeps the previous position.
                guard revealInbox else { return }
                revealInbox = false
                scroll.scrollTo("inbox", anchor: .top)
            }
        }
        .background(RipcordTheme.palette.navigation)
        .safeAreaInset(edge: .bottom, spacing: 0) { footer }
        .navigationTitle(session.state?.server.name ?? "")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(RipcordTheme.palette.navigation, for: .navigationBar)
        .toolbarBackground(.visible, for: .navigationBar)
    }

    private var navigation: some View {
        NavigationStack(path: $path) {
            channelList.toolbar {
                let mascot = ToolbarItem(placement: .topBarLeading) {
                    Image("RipcordLogo").resizable().scaledToFit().frame(width: 30, height: 26)
                        .foregroundStyle(RipcordTheme.palette.accent)
                        .accessibilityLabel("Ripcord")
                }
                if #available(iOS 26, *) {
                    mascot.sharedBackgroundVisibility(.hidden)
                } else {
                    mascot
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Menu {
                        Button("Settings", systemImage: "gearshape") { sheet = .settings }
                        Button("Members", systemImage: "person.2") { sheet = .members }
                        if session.state?.supportsDirects == true {
                            Button("Blocked members", systemImage: "person.crop.circle.badge.minus") {
                                sheet = .blocked
                            }
                        }
                        #if DEBUG
                            Menu("Developer", systemImage: "hammer") {
                                Button("Component library", systemImage: "square.grid.2x2") {
                                    sheet = .componentLibrary
                                }
                            }
                        #endif
                        Divider()
                        Button("Sign out", systemImage: "rectangle.portrait.and.arrow.right", role: .destructive) {
                            Task { await session.signOut() }
                        }
                        .accessibilityIdentifier("signOut")
                    } label: {
                        Image(systemName: "ellipsis").foregroundStyle(RipcordTheme.palette.body)
                            .accessibilityLabel("Server menu")
                    }
                    .accessibilityIdentifier("serverMenu")
                }
            }
            .navigationDestination(for: ChatDestination.self) { destination in
                if case .channel(let channelId) = destination,
                    session.state?.channels.first(where: { $0.id == channelId })?.kind == .voice
                {
                    VoiceChannelView(session: session, channelId: channelId)
                } else {
                    ChatView(session: session, destination: destination, open: { path = [$0] }) {
                        inboxOpen = true
                        revealInbox = true
                        path = []
                    }
                    .id(destination)
                }
            }
        }
        .sheet(item: $sheet) { route in
            switch route {
            case .settings:
                NavigationStack {
                    List {
                        Section("Connected server") {
                            Text(session.clientURL).textSelection(.enabled)
                            Text(trustNotice()).accessibilityIdentifier("trustNotice")
                        }
                        AccountSettings(session: session)
                    }
                    .navigationTitle("Settings")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) {
                            Button("Done") { sheet = nil }
                        }
                    }
                }
                .presentationDetents([.large])
            case .picker:
                NavigationStack { DirectPicker(session: session, open: open) }
            case .members, .blocked:
                MembersView(session: session, blockedOnly: route == .blocked, open: open)
            #if DEBUG
                case .componentLibrary:
                    ComponentLibrary()
            #endif
            }
        }
        // Includes leaving a group on another device, even under a voice screen.
        .onChange(of: session.state) { _, state in
            guard let state else { return }
            path.removeAll { $0.room(in: state, directory: session.directory) == nil }
            if !state.supportsDirects && (sheet == .picker || sheet == .blocked) { sheet = nil }
        }
    }

    private func open(_ destination: ChatDestination) {
        sheet = nil
        path = [destination]
    }

    private func inbox(_ state: ClientState) -> some View {
        let canSend = session.client?.hasPermission(permission: .sendMessages) == true
        let unread = state.directUnread
        // The core orders the inbox by activity. Unread rows never use a recent slot.
        let read = state.directs.filter { unread[$0.id] == nil }
        let recent = Set(read.prefix(6).map(\.id))
        let rows = showAll ? state.directs : state.directs.filter { unread[$0.id] != nil || recent.contains($0.id) }
        return VStack(spacing: 0) {
            HStack {
                Button {
                    inboxOpen.toggle()
                } label: {
                    HStack(spacing: RipcordTheme.Space.sm) {
                        Text("Direct Messages").font(RipcordTheme.Typography.section)
                            .multilineTextAlignment(.leading)
                        Image(systemName: inboxOpen ? "chevron.down" : "chevron.right")
                            .font(RipcordTheme.Typography.timestamp).accessibilityHidden(true)
                        if !inboxOpen { UnreadBadge(count: unread.values.reduce(0, +)) }
                        Spacer(minLength: 0)
                    }
                    .foregroundStyle(RipcordTheme.palette.secondary)
                    .frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(.isHeader)
                .accessibilityValue(inboxOpen ? "Expanded" : "Collapsed")
                .accessibilityIdentifier("toggleDirects")
                Button { sheet = .picker } label: {
                    Image(systemName: "square.and.pencil")
                        .font(RipcordTheme.Typography.navigation)
                        .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .tint(RipcordTheme.palette.secondary)
                .disabled(!canSend)
                .accessibilityLabel("New message")
                .accessibilityIdentifier("newMessage")
            }
            .padding(.leading, RipcordTheme.Space.sm)
            if inboxOpen {
                if state.directs.isEmpty || !canSend {
                    VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                        if canSend {
                            Text("No conversations yet. Tap \(Image(systemName: "square.and.pencil")) to start one.")
                                .accessibilityLabel("No conversations yet. Choose New message to start one.")
                        } else {
                            if state.directs.isEmpty { Text("No conversations yet.") }
                            Text("You don’t have permission to send messages on this server.")
                        }
                    }
                    .font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, RipcordTheme.Space.sm)
                }
                ForEach(rows, id: \.id) { direct in
                    directRow(direct, state: state, unread: unread[direct.id] ?? 0)
                }
                if read.count > recent.count {
                    Button { showAll.toggle() } label: {
                        Text(showAll ? "Show less" : "Show all (\(state.directs.count))")
                            .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.accent)
                            .padding(.leading, RipcordTheme.Space.sm + RipcordTheme.Size.touch + RipcordTheme.Space.sm)
                            .frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .accessibilityIdentifier("showAllDirects")
                }
            }
        }
    }

    @ViewBuilder private func directRow(_ direct: DirectSummary, state: ClientState, unread: Int64) -> some View {
        let group = direct.kind == .groupDirect
        let peerId = direct.memberIds.first { $0 != state.me.id }
        let peer = group ? nil : peerId.flatMap { session.directory.byId[$0] }
        let destination: ChatDestination? = group ? .group(direct.id) : peer.map { .peer($0.id) }
        if let destination {
            let date = direct.lastActivity
            let timestamp = Text(activityTime(date))
                .accessibilityLabel("Last activity \(date.formatted(date: .abbreviated, time: .shortened))")
            let stacked = dynamicTypeSize.isAccessibilitySize
            NavigationLink(value: destination) {
                HStack(alignment: stacked ? .top : .center, spacing: RipcordTheme.Space.sm) {
                    DirectAvatar(session: session, memberIds: direct.memberIds, group: group)
                        .overlay(alignment: .bottomTrailing) {
                            if let peer, !peer.banned, !state.blockedUserIds.contains(peer.id) {
                                PresenceDot(color: peer.status.color, background: RipcordTheme.palette.navigation)
                            }
                        }
                    VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                        HStack(alignment: .firstTextBaseline, spacing: RipcordTheme.Space.sm) {
                            Text(direct.title(excluding: state.me.id, directory: session.directory))
                                .font(RipcordTheme.Typography.navigation).bold(unread > 0)
                                .foregroundStyle(unread > 0 ? RipcordTheme.palette.heading : RipcordTheme.palette.body)
                                .lineLimit(stacked ? nil : 1).truncationMode(.middle)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            if !stacked { timestamp.fixedSize() }
                        }
                        HStack(alignment: stacked ? .top : .center) {
                            Text(peer?.directStatus(in: state) ?? direct.memberCount)
                            Spacer(minLength: 0)
                            VStack(alignment: .trailing, spacing: RipcordTheme.Space.xs) {
                                if stacked { timestamp }
                                UnreadBadge(count: unread)
                            }
                            .layoutPriority(1)
                        }
                    }
                    .font(RipcordTheme.Typography.timestamp).foregroundStyle(RipcordTheme.palette.secondary)
                }
                .padding(.horizontal, RipcordTheme.Space.sm).padding(.vertical, RipcordTheme.Space.xs)
                .unreadDot(unread > 0)
                .contentShape(Rectangle())
                .accessibilityElement(children: .combine)
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("direct-\(direct.id)")
        }
    }

    private func activityTime(_ date: Date) -> String {
        if Calendar.current.isDateInToday(date) { return date.formatted(date: .omitted, time: .shortened) }
        if Calendar.current.isDate(date, equalTo: .now, toGranularity: .year) {
            return date.formatted(.dateTime.month(.abbreviated).day())
        }
        return date.formatted(date: .numeric, time: .omitted)
    }

    @ViewBuilder private func row(_ channel: Channel) -> some View {
        let unread = session.state?.readStates.first { $0.channelId == channel.id }?.unreadCount ?? 0
        let voiceKind: ChannelRow.Kind = session.voice?.channelId == channel.id ? .currentVoice : .voice
        NavigationLink(value: ChatDestination.channel(channel.id)) {
            ChannelRow(name: channel.name, kind: channel.kind == .voice ? voiceKind : .text,
                       isPrivate: channel.private, unread: unread)
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("channel-\(channel.name)")
        if channel.kind == .voice {
            voiceMembers(channel)
        }
    }

    /// Who sits in a voice channel, under its row.
    @ViewBuilder private func voiceMembers(_ channel: Channel) -> some View {
        let seats = (session.state?.voice ?? []).filter { $0.channelId == channel.id }
            .sorted { $0.userId < $1.userId }
        let call = session.voice?.channelId == channel.id ? session.voice : nil
        ForEach(seats, id: \.userId) { seat in
            let name = session.directory.profileNames[seat.userId] ?? "User \(seat.userId)"
            let avatar = session.directory.byId[seat.userId]?.avatar
            let speaking = call?.speaking.contains(seat.userId) == true
            let local = seat.userId == call?.myId ? call : nil
            let deafened = local?.deafened ?? seat.state.soundMuted
            HStack(spacing: RipcordTheme.Space.sm) {
                MemberAvatar(name: name, userId: seat.userId, imageURL: avatar.flatMap(session.url(of:)))
                    .overlay {
                        if speaking { Circle().stroke(RipcordTheme.palette.speaking, lineWidth: 3) }
                    }
                    .scaleEffect(0.6).frame(width: min(seatSize, 32), height: min(seatSize, 32))
                Text(name).font(RipcordTheme.Typography.navigation)
                    .foregroundStyle(speaking ? RipcordTheme.palette.heading : RipcordTheme.palette.secondary)
                Spacer(minLength: 0)
                if deafened || (local?.micMuted ?? seat.state.micMuted) {
                    Image(systemName: deafened ? "headphones.slash" : "mic.slash.fill")
                        .font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.silenced)
                        .accessibilityLabel(deafened ? "Deafened" : "Muted")
                }
                if seat.state.sharingScreen {
                    Text("Live").font(RipcordTheme.Typography.section).foregroundStyle(RipcordTheme.palette.liveScreen)
                        .padding(.horizontal, RipcordTheme.Space.sm).padding(.vertical, RipcordTheme.Space.xs)
                        .background(RipcordTheme.palette.liveBadge, in: Capsule())
                        .accessibilityLabel("Sharing screen")
                }
            }
            .padding(.leading, RipcordTheme.Space.xl + RipcordTheme.Space.sm)
            .padding(.horizontal, RipcordTheme.Space.sm).padding(.vertical, RipcordTheme.Space.xs)
            .accessibilityElement(children: .combine)
            .accessibilityValue(speaking ? "Speaking" : "")
            .accessibilityIdentifier("voiceSeat-\(name)")
        }
    }

    /// The call's controls while in voice; tapping the channel opens it.
    @ViewBuilder private var voiceBar: some View {
        if let voice = session.voice, let channelId = voice.channelId {
            VoiceBar(
                voice: voice,
                channelName: session.state?.channels.first { $0.id == channelId }?.name ?? "Voice"
            ) {
                if path.last != .channel(channelId) { path.append(.channel(channelId)) }
            }
        }
    }

    @ViewBuilder private var footer: some View {
        if session.voice?.channelId == nil, let me = session.state?.me {
            let name = session.directory.profileNames[me.id] ?? me.identity
            let avatar = session.directory.byId[me.id]?.avatar
            let reconnecting = session.showsReconnectWarning
            let status = reconnecting ? "Reconnecting" : "Online"
            Button { sheet = .settings } label: {
                HStack(spacing: RipcordTheme.Space.sm) {
                    MemberAvatar(name: name, userId: me.id, imageURL: avatar.flatMap(session.url(of:)))
                        .overlay(alignment: .bottomTrailing) {
                            PresenceDot(color: reconnecting ? RipcordTheme.palette.away : RipcordTheme.palette.online,
                                        background: RipcordTheme.palette.navigation)
                        }
                        .frame(minWidth: RipcordTheme.Size.touch)
                    VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                        Text(name).font(RipcordTheme.Typography.navigation).fontWeight(.semibold)
                            .foregroundStyle(RipcordTheme.palette.heading).lineLimit(1).truncationMode(.middle)
                        Text(status).font(RipcordTheme.Typography.timestamp).foregroundStyle(RipcordTheme.palette.secondary)
                    }
                    Spacer(minLength: 0)
                    Image(systemName: "gearshape").foregroundStyle(RipcordTheme.palette.secondary)
                }
                .padding(.horizontal, RipcordTheme.Space.xl)
                .padding(.vertical, RipcordTheme.Space.sm)
                .contentShape(Rectangle())
            }
            .buttonStyle(AccountRowStyle())
            .accessibilityLabel("\(name), \(status)")
            .accessibilityHint("Opens Settings")
            .accessibilityIdentifier("accountSettings")
            .background(RipcordTheme.palette.navigation, ignoresSafeAreaEdges: .bottom)
            .overlay(alignment: .top) {
                LinearGradient(colors: [.clear, RipcordTheme.palette.navigation], startPoint: .top, endPoint: .bottom)
                    .frame(height: RipcordTheme.Space.lg).offset(y: -RipcordTheme.Space.lg)
                    .allowsHitTesting(false)
            }
        }
    }
}

private struct AccountRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.background(configuration.isPressed ? RipcordTheme.palette.selected : .clear)
    }
}

struct ChannelRow: View {
    enum Kind { case text, voice, currentVoice }

    let name: String
    let kind: Kind
    var isPrivate = false
    var unread: Int64 = 0

    var body: some View {
        let colors = RipcordTheme.palette
        let ink = unread > 0 ? colors.heading : colors.secondary
        HStack(spacing: RipcordTheme.Space.sm) {
            Image(systemName: kind == .text ? "number" : "speaker.wave.2")
                .font(RipcordTheme.Typography.navigation)
                .foregroundStyle(kind == .currentVoice ? colors.accent : ink)
                .frame(minWidth: RipcordTheme.Space.xl)
                .accessibilityHidden(true)
            Text(name).font(RipcordTheme.Typography.navigation).bold(unread > 0)
                .foregroundStyle(ink).multilineTextAlignment(.leading)
            if isPrivate {
                Image(systemName: "lock.fill").font(RipcordTheme.Typography.timestamp)
                    .foregroundStyle(colors.secondary).accessibilityLabel("Private")
            }
            Spacer(minLength: 0)
            UnreadBadge(count: unread)
        }
        .padding(RipcordTheme.Space.sm)
        .frame(minHeight: RipcordTheme.Size.touch)
        .unreadDot(unread > 0)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityHint(kind == .text ? "Text channel" : "Voice channel")
        .accessibilityValue(kind == .currentVoice ? "In call" : "")
    }
}

struct PresenceDot: View {
    let color: Color
    let background: Color

    var body: some View {
        Circle().fill(color)
            .frame(width: RipcordTheme.Space.md, height: RipcordTheme.Space.md)
            .overlay(Circle().stroke(background, lineWidth: 2))
            .accessibilityHidden(true)
    }
}

private extension View {
    func unreadDot(_ visible: Bool) -> some View {
        overlay(alignment: .leading) {
            if visible {
                Circle().fill(RipcordTheme.palette.heading).frame(width: 6, height: 6)
                    .accessibilityHidden(true)
            }
        }
    }
}

private struct UnreadBadge: View {
    let count: Int64

    var body: some View {
        if count > 0 {
            Text(count > 99 ? "99+" : "\(count)")
                .font(RipcordTheme.Typography.timestamp.bold()).monospacedDigit()
                .foregroundStyle(RipcordTheme.palette.onBadge)
                .padding(.horizontal, RipcordTheme.Space.sm).padding(.vertical, RipcordTheme.Space.xs)
                .background(RipcordTheme.palette.badge, in: Capsule())
                .fixedSize()
                .accessibilityLabel("\(count) unread")
        }
    }
}
