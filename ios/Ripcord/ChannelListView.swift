import SwiftUI

/// The server's channels by category, with unread counts and who is in each
/// voice channel. Text channels open their chat and voice channels their
/// call. The voice bar stays under every screen while in a call.
struct ChannelListView: View {
    private enum Sheet: Identifiable {
        case picker, members, blocked
        var id: Self { self }
    }

    let session: SessionModel
    @State private var path: [ChatDestination] = []
    @State private var sheet: Sheet?
    @State private var inboxOpen = true
    @State private var showAll = false
    @State private var inboxVisit = 0
    @ScaledMetric(relativeTo: .body) private var channelIconSize = 17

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
        NavigationStack(path: $path) {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    if session.status == .reconnecting {
                        Label("Reconnecting…", systemImage: "arrow.triangle.2.circlepath")
                            .font(.callout.weight(.medium))
                            .foregroundStyle(RipcordTheme.danger)
                            .padding(12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(RipcordTheme.dangerSurface, in: RoundedRectangle(cornerRadius: 10))
                            .accessibilityIdentifier("reconnecting")
                    }
                    if let state = session.state, state.supportsDirects {
                        inbox(state)
                    }
                    ForEach(sections, id: \.category?.id) { section in
                        VStack(alignment: .leading, spacing: 0) {
                            if let category = section.category {
                                Text(category.name)
                                    .textCase(.uppercase).font(.caption.weight(.semibold)).tracking(0.8)
                                    .foregroundStyle(RipcordTheme.muted)
                                    .frame(minHeight: 32, alignment: .bottom)
                                    .padding(.horizontal, 8)
                                    .accessibilityAddTraits(.isHeader)
                            }
                            ForEach(section.channels, id: \.id) { channel in
                                row(channel)
                            }
                        }
                    }
                }
                .padding(16)
            }
            // The unread shortcut returns to the top. Back keeps the current scroll position.
            .id(inboxVisit)
            .background(RipcordTheme.sidebar)
            .safeAreaInset(edge: .bottom) { footer }
            .navigationTitle(session.state?.server.name ?? "")
            .navigationBarTitleDisplayMode(.inline)
            .toolbarBackground(RipcordTheme.sidebar, for: .navigationBar)
            .toolbarBackground(.visible, for: .navigationBar)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Image("RipcordLogo").resizable().scaledToFit().frame(width: 30, height: 26)
                        .accessibilityLabel("Ripcord")
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Menu {
                        Button("Members", systemImage: "person.2") { sheet = .members }
                        if session.state?.supportsDirects == true {
                            Button("Blocked members", systemImage: "person.crop.circle.badge.minus") {
                                sheet = .blocked
                            }
                        }
                        Divider()
                        Button("Sign out", systemImage: "rectangle.portrait.and.arrow.right", role: .destructive) {
                            Task { await session.signOut() }
                        }
                        .accessibilityIdentifier("signOut")
                    } label: {
                        Image(systemName: "ellipsis.circle").accessibilityLabel("Server menu")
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
                        inboxVisit += 1
                        path = []
                    }
                    .id(destination)
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { voiceBar }
        .sheet(item: $sheet) { route in
            switch route {
            case .picker:
                NavigationStack { DirectPicker(session: session, open: open) }
            case .members, .blocked:
                MembersView(session: session, blockedOnly: route == .blocked, open: open)
            }
        }
        // Includes leaving a group on another device, even under a voice screen.
        .onChange(of: session.state) { _, state in
            guard let state else { return }
            path.removeAll { $0.room(in: state, directory: session.directory) == nil }
            if !state.supportsDirects && sheet != .members { sheet = nil }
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
                    HStack {
                        Image(systemName: inboxOpen ? "chevron.down" : "chevron.right")
                            .font(.caption.bold()).foregroundStyle(RipcordTheme.muted)
                            .frame(width: 12).accessibilityHidden(true)
                        Text("Direct Messages").font(.headline)
                        if !inboxOpen { badge(unread.values.reduce(0, +)) }
                        Spacer(minLength: 0)
                    }
                    .frame(minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(.isHeader)
                .accessibilityValue(inboxOpen ? "Expanded" : "Collapsed")
                .accessibilityIdentifier("toggleDirects")
                Button { sheet = .picker } label: {
                    Image(systemName: "square.and.pencil").frame(width: 44, height: 44)
                }
                .disabled(!canSend)
                .accessibilityLabel("New message")
                .accessibilityIdentifier("newMessage")
            }
            .padding(.leading, 8)
            if inboxOpen {
                if state.directs.isEmpty || !canSend {
                    VStack(alignment: .leading, spacing: 4) {
                        if canSend {
                            Text("No conversations yet. Tap \(Image(systemName: "square.and.pencil")) to start one.")
                                .accessibilityLabel("No conversations yet. Choose New message to start one.")
                        } else {
                            if state.directs.isEmpty { Text("No conversations yet.") }
                            Text("You don’t have permission to send messages on this server.")
                        }
                    }
                    .font(.callout).foregroundStyle(RipcordTheme.muted)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 8)
                }
                ForEach(rows, id: \.id) { direct in
                    directRow(direct, state: state, unread: unread[direct.id] ?? 0)
                }
                if read.count > recent.count {
                    Button(showAll ? "Show less" : "Show all (\(state.directs.count))") { showAll.toggle() }
                        .font(.callout.weight(.medium)).frame(minHeight: 44)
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
            NavigationLink(value: destination) {
                HStack(spacing: 12) {
                    DirectAvatar(session: session, memberIds: direct.memberIds, group: group)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(direct.title(excluding: state.me.id, directory: session.directory))
                            .font(.body.weight(unread > 0 ? .bold : .medium))
                            .lineLimit(1).truncationMode(.middle)
                        HStack {
                            Text(peer?.directStatus(in: state) ?? direct.memberCount)
                            Spacer(minLength: 0)
                            Text(activityTime(date))
                                .accessibilityLabel("Last activity \(date.formatted(date: .abbreviated, time: .shortened))")
                        }
                        .font(.caption).foregroundStyle(RipcordTheme.muted)
                    }
                    badge(unread).fixedSize()
                }
                .padding(.horizontal, 8).padding(.vertical, 4)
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

    @ViewBuilder private func badge(_ unread: Int64) -> some View {
        if unread > 0 {
            Text(unread > 99 ? "99+" : "\(unread)")
                .font(.caption.weight(.bold)).monospacedDigit()
                .foregroundStyle(RipcordTheme.onAccent)
                .padding(.horizontal, 7)
                .frame(minWidth: 22, minHeight: 22)
                .background(RipcordTheme.accent, in: Capsule())
                .accessibilityLabel("\(unread) unread")
        }
    }

    @ViewBuilder private func row(_ channel: Channel) -> some View {
        let unread = session.state?.readStates.first { $0.channelId == channel.id }?.unreadCount ?? 0
        let label = HStack(spacing: 12) {
            Image(systemName: channel.kind == .voice ? "speaker.wave.2" : "number")
                .font(.system(size: min(channelIconSize, 24)))
                .foregroundStyle(RipcordTheme.muted)
                .frame(width: 24)
                .accessibilityHidden(true)
            Text(channel.name).font(.body.weight(unread > 0 ? .bold : .medium))
                .foregroundStyle(RipcordTheme.text)
                .multilineTextAlignment(.leading)
            if channel.private {
                Image(systemName: "lock.fill").font(.caption)
                    .foregroundStyle(RipcordTheme.muted)
                    .accessibilityLabel("Private")
            }
            Spacer()
            badge(unread)
        }
        .padding(.horizontal, 8).padding(.vertical, 10)
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityHint(channel.kind == .voice ? "Voice channel" : "Text channel")

        NavigationLink(value: ChatDestination.channel(channel.id)) { label }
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
        ForEach(seats, id: \.userId) { seat in
            let name = session.state?.members.first { $0.id == seat.userId }?.name ?? "User \(seat.userId)"
            HStack(spacing: 8) {
                MemberAvatar(name: name, userId: seat.userId)
                    .scaleEffect(0.6).frame(width: 24, height: 24)
                Text(name).font(.subheadline).foregroundStyle(RipcordTheme.muted)
                if seat.state.micMuted {
                    Image(systemName: "mic.slash.fill").font(.caption)
                        .foregroundStyle(RipcordTheme.danger).accessibilityLabel("Muted")
                }
                if seat.state.sharingScreen {
                    Text("Live").font(.caption2.bold()).foregroundStyle(RipcordTheme.liveScreen)
                        .accessibilityLabel("Sharing screen")
                }
                Spacer()
            }
            .padding(.leading, 44).padding(.vertical, 2)
            .accessibilityElement(children: .combine)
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
        if let me = session.state?.me {
            let name = session.state?.members.first { $0.id == me.id }?.name ?? me.identity
            HStack(spacing: 12) {
                MemberAvatar(name: name, userId: me.id)
                VStack(alignment: .leading, spacing: 3) {
                    Text(name).font(.subheadline.weight(.semibold))
                    HStack(spacing: 6) {
                        Circle()
                            .fill(session.status == .connected ? RipcordTheme.online : RipcordTheme.muted)
                            .frame(width: 8, height: 8)
                        Text(session.status == .connected ? "Online" : "Reconnecting")
                            .font(.caption).foregroundStyle(RipcordTheme.muted)
                    }
                }
                Spacer()
            }
            .padding(.horizontal, 16).padding(.vertical, 10)
            .background(RipcordTheme.sidebar)
            .accessibilityElement(children: .combine)
        }
    }
}
