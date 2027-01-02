import SwiftUI

enum HomeRoute: Hashable {
    case room(ChatDestination)
    case password, twoFactor, alerts, about
}

extension ClientState {
    /// Follow the core's activity order. Unread conversations don't use a recent slot.
    func compactInbox(unread: [Int64: Int64]) -> [DirectSummary] {
        var remaining = 6
        return directs.filter { direct in
            if unread[direct.id] != nil { return true }
            guard remaining > 0 else { return false }
            remaining -= 1
            return true
        }
    }

    /// The server already filters text channels by read access. Voice also needs Join.
    func channelSections(canJoin: (Int64) -> Bool) -> [(category: Category?, channels: [Channel])] {
        let available = channels.filter { $0.kind == .text || ($0.kind == .voice && canJoin($0.id)) }
        let grouped = Dictionary(grouping: available, by: \.categoryId)
        var sections: [(category: Category?, channels: [Channel])] = []
        if let loose = grouped[nil] { sections.append((nil, loose)) }
        for category in categories {
            if let rows = grouped[category.id] { sections.append((category, rows)) }
        }
        return sections
    }

    func keepsChannelOpen(_ id: Int64, canJoinVoice: @autoclosure () -> Bool) -> Bool {
        guard let channel = channels.first(where: { $0.id == id }) else { return false }
        guard channel.kind == .voice else { return true }
        guard canJoinVoice() else { return false }
        // Making a room public removes its private grants before ChannelUpdated arrives.
        // Keep an existing route through that gap, but never offer a new one on that basis.
        guard channel.private, let access = channelPermissions.first(where: { $0.channelId == id }) else { return true }
        return access.permissions.contains(.viewChannel) && access.permissions.contains(.join)
    }
}

struct ChannelListView: View {
    private enum Sheet: Identifiable {
        case picker, members, blocked, server
        #if DEBUG
            case componentLibrary
        #endif
        var id: Self { self }
    }

    let session: SessionModel
    @EnvironmentObject private var notifications: PushNotifications
    @Environment(\.scenePhase) private var scenePhase
    @State private var path: [HomeRoute] = []
    @State private var chatRevision = 0
    @State private var sheet: Sheet?
    @State private var tab = HomeTab.channels
    @AppStorage(InteractionSounds.enabledKey) private var soundEffects = true
    @State private var showAll = false
    @State private var revealUnread = false
    @State private var noticesDismissed = false
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var seatSize = RipcordTheme.Size.avatar * 0.6

    var body: some View {
        VStack(spacing: 0) {
            NavigationStack(path: $path) {
                Group {
                    if let state = session.state { home(state).accessibilityHidden(sheet != nil) }
                }
                .navigationDestination(for: HomeRoute.self) { route in
                    switch route {
                    case .password: ChangePasswordView(session: session)
                    case .twoFactor: TwoFactorView(session: session)
                    case .alerts: NotificationSettingsView(session: session)
                    case .about: AboutView()
                    case .room(let destination): room(destination)
                    }
                }
            }
            // An inset on the stack can cover the chat's own composer inset.
            if !path.isEmpty, let voiceBar {
                voiceBar.background(RipcordTheme.palette.navigation)
                    .overlay(alignment: .top) { RipcordTheme.palette.rule.frame(height: 1) }
            }
        }
        .sheet(item: $sheet) { route in
            switch route {
            case .server:
                ServerSheet(session: session, members: { sheet = .members }, blocked: { sheet = .blocked })
            case .picker:
                NavigationStack { DirectPicker(session: session, open: open) }
            case .members, .blocked:
                MembersView(session: session, blockedOnly: route == .blocked, open: open)
            #if DEBUG
                case .componentLibrary: ComponentLibrary()
            #endif
            }
        }
        .onChange(of: session.alertRevision, initial: true) { _, _ in
            notifications.reload(session)
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { notifications.reload(session) }
        }
        .onChange(of: path.last, initial: true) { _, route in
            if case .room(let room) = route { notifications.visibleRoom = room }
            else { notifications.visibleRoom = nil }
        }
        .task(id: AlertRoute(tap: notifications.destination, revision: session.alertRevision)) {
            guard let room = await notifications.consumeTap(session) else { return }
            // A sheet or attachment viewer can cover the very chat we need to reveal.
            if path.last == .room(room), notifications.visibleRoom == nil { chatRevision += 1 }
            open(room)
        }
        .onChange(of: session.state) { _, state in
            guard let state else { return }
            // Includes leaving a group on another device, even under a voice screen.
            path.removeAll { route in
                guard case .room(let room) = route else { return false }
                if case .channel(let id) = room {
                    return !state.keepsChannelOpen(
                        id, canJoinVoice: session.client?.hasPermission(permission: .joinVoiceChannels) == true)
                }
                return room.room(in: state, directory: session.directory) == nil
            }
            if !state.supportsDirects {
                if sheet == .picker || sheet == .blocked { sheet = nil }
                if tab == .messages { tab = .channels }
            }
        }
    }

    private struct AlertRoute: Equatable {
        let tap: PushNotifications.Destination?
        let revision: Int
    }

    @ViewBuilder private func room(_ destination: ChatDestination) -> some View {
        if case .channel(let id) = destination, session.state?.channels.first(where: { $0.id == id })?.kind == .voice {
            VoiceChannelView(session: session, channelId: id)
        } else {
            ChatView(session: session, destination: destination, open: open) {
                tab = .messages
                revealUnread = true
                path = []
            }
            .id(destination)
            .id(chatRevision)
        }
    }

    private func open(_ destination: ChatDestination) {
        sheet = nil
        tab = destination.isDirect ? .messages : .channels
        path = [.room(destination)]
    }

    private var voiceBar: VoiceBar? {
        guard let voice = session.voice, let id = voice.channelId else { return nil }
        let mute: (() -> Void)? = voice.canSpeak ? { voice.toggleMute() } : nil
        return VoiceBar(
            channelName: session.state?.channels.first { $0.id == id }?.name ?? "Voice",
            reconnecting: voice.showsReconnecting, micMuted: voice.micMuted, deafened: voice.deafened,
            speakerOn: voice.speakerOn, publishing: voice.publishing,
            stopCamera: voice.camera.position == nil ? nil : { voice.camera.stop() },
            broadcast: voice.screen.sharing ? ScreenBroadcastBar(live: voice.screen.phase == .live) { voice.screen.stop() } : nil,
            onOpen: {
                let route = HomeRoute.room(.channel(id))
                if path.last != route { path.append(route) }
            },
            toggleSpeaker: { voice.toggleSpeaker() },
            toggleMute: mute, toggleDeafen: { voice.toggleDeafen() },
            leave: { Task { await voice.leave() } })
    }

    private func home(_ state: ClientState) -> some View {
        let p = RipcordTheme.palette
        let me = state.me
        let avatar = MemberAvatar(name: session.directory.profileNames[me.id] ?? me.identity, userId: me.id,
                                  imageURL: session.directory.byId[me.id]?.avatar.flatMap(session.url(of:)))
        let channels = Set(state.channels.map(\.id))
        let unread = state.readStates.filter { channels.contains($0.channelId) }.reduce(0) { $0 + $1.unreadCount }
        return VStack(spacing: 0) {
            HomeHeader(tab: tab, server: state.server.name, avatar: avatar, reconnecting: session.showsReconnectWarning,
                       canSend: canSend, serverMenu: { sheet = .server }, members: { sheet = .members },
                       newMessage: { sheet = .picker })
            VStack(spacing: 0) {
                if session.showsReconnectWarning && tab != .you {
                    Label("Reconnecting…", systemImage: "arrow.triangle.2.circlepath")
                        .font(RipcordTheme.Typography.label)
                        .foregroundStyle(p.danger)
                        .padding(RipcordTheme.Space.md)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(p.dangerSurface, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
                        .padding(.horizontal, RipcordTheme.Space.lg).padding(.top, RipcordTheme.Space.md)
                        .accessibilityIdentifier("reconnecting")
                }
                // End the scrollable hit area above the dock, including its side gutters.
                content(state)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .contentShape(Rectangle())
                    .overlay(alignment: .bottom) {
                        LinearGradient(colors: [.clear, p.navigation], startPoint: .top, endPoint: .bottom)
                            .frame(height: RipcordTheme.Space.xl).allowsHitTesting(false)
                    }
                HomeDock(selection: $tab, avatar: avatar, reconnecting: session.showsReconnectWarning,
                         channelUnread: unread, directUnread: state.supportsDirects ? state.directUnread.values.reduce(0, +) : nil,
                         call: voiceBar)
                    .padding(.horizontal, RipcordTheme.Space.xl)
                    .padding(.vertical, RipcordTheme.Space.xs)
            }
            .background(p.navigation)
            .clipShape(UnevenRoundedRectangle(topLeadingRadius: RipcordTheme.Radius.home,
                                              topTrailingRadius: RipcordTheme.Radius.home))
        }
        .background(p.navigation.ignoresSafeArea())
    }

    @ViewBuilder private func content(_ state: ClientState) -> some View {
        switch tab {
        case .channels: channelList(state)
        case .messages:
            ScrollViewReader { proxy in
                ScrollView { inbox(state).padding(RipcordTheme.Space.lg) }
                    .onAppear {
                        guard revealUnread else { return }
                        revealUnread = false
                        let unread = state.directUnread
                        if let first = state.directs.first(where: { unread[$0.id] != nil }) {
                            proxy.scrollTo(first.id, anchor: .top)
                        }
                    }
            }
        case .you: settings
        }
    }

    private var settings: some View {
        let p = RipcordTheme.palette
        return List {
            SettingsSection(title: "Connected server") {
                Text(session.clientURL).textSelection(.enabled)
                Text(trustNotice()).font(RipcordTheme.Typography.caption).foregroundStyle(p.secondary)
                    .accessibilityIdentifier("trustNotice")
            }
            SettingsSection(title: "On this device") {
                Toggle(isOn: $soundEffects) {
                    Text("Sound effects")
                    Text("Effects follow Silent Mode outside calls. During calls, use this switch.")
                        .font(RipcordTheme.Typography.caption).foregroundStyle(p.secondary)
                }
                .accessibilityIdentifier("soundEffects")
                .onChange(of: soundEffects) { _, enabled in
                    if !enabled { InteractionSounds.stop() }
                }
            }
            AccountSettings(session: session)
            Section {
                NavigationLink(value: HomeRoute.about) {
                    HStack(spacing: RipcordTheme.Space.md) {
                        RipcordMark(width: RipcordTheme.Size.rowMark)
                        Text("About Ripcord")
                    }
                }
            }
            .listRowBackground(p.raised)
            #if DEBUG
                SettingsSection(title: "Developer") {
                    Button("Component library", systemImage: "square.grid.2x2") { sheet = .componentLibrary }
                }
            #endif
        }
        .font(RipcordTheme.Typography.navigation)
        .foregroundStyle(p.body)
        .scrollContentBackground(.hidden)
    }

    private func channelList(_ state: ClientState) -> some View {
        let sections = state.channelSections { session.can(.joinVoiceChannels, in: $0) }
        return ScrollView {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                if !noticesDismissed, !state.me.resetNotices.isEmpty {
                    HStack(alignment: .top) {
                        Text(state.me.resetNotices.joined(separator: "\n"))
                            .foregroundStyle(RipcordTheme.palette.heading)
                        Spacer()
                        Button("Dismiss", systemImage: "xmark") { noticesDismissed = true }
                            .labelStyle(.iconOnly)
                    }
                }
                if sections.isEmpty {
                    Text("No channels available. Ask a server admin for access.")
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
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, RipcordTheme.Space.lg)
            .padding(.top, RipcordTheme.Space.sm)
            .padding(.bottom, RipcordTheme.Space.lg)
        }
    }

    private var canSend: Bool { session.client?.hasPermission(permission: .sendMessages) == true }

    private func inbox(_ state: ClientState) -> some View {
        let unread = state.directUnread
        let compact = state.compactInbox(unread: unread)
        let rows = showAll ? state.directs : compact
        return VStack(spacing: 0) {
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
            if compact.count < state.directs.count {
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
            NavigationLink(value: HomeRoute.room(destination)) {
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
        NavigationLink(value: HomeRoute.room(.channel(channel.id))) {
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
                if local.map({ $0.camera.preview != nil }) ?? seat.state.webcamEnabled {
                    Image(systemName: "video.fill").foregroundStyle(RipcordTheme.palette.liveScreen)
                        .accessibilityLabel("Sharing camera")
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
