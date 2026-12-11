import SwiftUI

/// The server's channels by category, with unread counts and who is in each
/// voice channel. Text channels open their chat and voice channels their
/// call. The voice bar stays under every screen while in a call.
struct ChannelListView: View {
    let session: SessionModel
    /// The open channels' ids.
    @State private var path: [Int64] = []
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
            .navigationDestination(for: Int64.self) { channelId in
                if session.state?.channels.first(where: { $0.id == channelId })?.kind == .voice {
                    VoiceChannelView(session: session, channelId: channelId)
                } else {
                    ChatView(session: session, channelId: channelId)
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { voiceBar }
        // A channel that disappears, such as one made private, closes its chat.
        .onChange(of: session.state?.channels) { _, channels in
            let visible = Set(channels?.map(\.id) ?? [])
            path.removeAll { !visible.contains($0) }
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
        .padding(.horizontal, 8).padding(.vertical, 10)
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityHint(channel.kind == .voice ? "Voice channel" : "Text channel")

        NavigationLink(value: channel.id) { label }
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
                if path.last != channelId { path.append(channelId) }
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
