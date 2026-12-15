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
                    ChatView(session: session, destination: destination) { path = [$0] }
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
            path.removeAll { $0.room(in: state) == nil }
            if !state.supportsDirects && sheet != .members { sheet = nil }
        }
    }

    private func open(_ destination: ChatDestination) {
        sheet = nil
        path = [destination]
    }

    private func inbox(_ state: ClientState) -> some View {
        let canSend = session.client?.hasPermission(permission: .sendMessages) == true
        return VStack(spacing: 0) {
            HStack {
                Text("Direct Messages").font(.headline).accessibilityAddTraits(.isHeader)
                Spacer()
                Button("New message", systemImage: "square.and.pencil") { sheet = .picker }
                    .labelStyle(.iconOnly).frame(width: 44, height: 44)
                    .disabled(!canSend)
                    .accessibilityIdentifier("newMessage")
            }
            .padding(.leading, 8)
            if !canSend {
                Text("You don’t have permission to send messages on this server.")
                    .font(.callout).foregroundStyle(RipcordTheme.muted)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 8)
            }
            ForEach(state.directs, id: \.id) { direct in
                let others = direct.others(in: state)
                let group = direct.kind == .groupDirect
                let name = direct.title(in: state)
                let count = state.readStates.first { $0.channelId == direct.id }?.unreadCount ?? 0
                if group || !others.isEmpty {
                    NavigationLink(value: group ? ChatDestination.group(direct.id) : .peer(others[0].id)) {
                        HStack(spacing: 12) {
                            ZStack {
                                if others.isEmpty { Image(systemName: "person.2") }
                                ForEach(others.prefix(2), id: \.id) { member in
                                    let offset: CGFloat = member.id == others.first?.id ? -6 : 6
                                    MemberAvatar(
                                        name: member.name, userId: member.id,
                                        imageURL: member.avatar.flatMap(session.url(of:))
                                    )
                                    .scaleEffect(group ? 0.72 : 1)
                                    .offset(x: group ? offset : 0, y: group ? offset : 0)
                                }
                            }
                            .frame(width: 44, height: 44)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(name).lineLimit(1).font(.body.weight(count > 0 ? .bold : .medium))
                                if group {
                                    Text("\(direct.memberIds.count) members")
                                        .font(.caption).foregroundStyle(RipcordTheme.muted)
                                } else if let peer = others.first {
                                    Text(
                                        state.blockedUserIds.contains(peer.id) ? "Blocked" : peer.status.label
                                    )
                                    .font(.caption).foregroundStyle(peer.status.color)
                                }
                            }
                            Spacer()
                            badge(count)
                        }
                        .padding(.horizontal, 8).padding(.vertical, 4)
                        .contentShape(Rectangle())
                        .accessibilityElement(children: .combine)
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("direct-\(direct.id)")
                }
            }
        }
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
