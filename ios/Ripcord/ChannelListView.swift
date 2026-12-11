import SwiftUI

/// The server's channels by category. Text channels open their chat; voice
/// channels arrive with the voice chunk.
struct ChannelListView: View {
    let session: SessionModel
    @State private var path: [Channel] = []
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
            .navigationDestination(for: Channel.self) { channel in
                ChatPlaceholderView(channel: channel)
            }
        }
        // A channel that disappears, such as one made private, closes its chat.
        .onChange(of: session.state?.channels) { _, channels in
            let visible = Set(channels?.map(\.id) ?? [])
            path.removeAll { !visible.contains($0.id) }
        }
    }

    @ViewBuilder private func row(_ channel: Channel) -> some View {
        let label = HStack(spacing: 12) {
            Image(systemName: channel.kind == .voice ? "speaker.wave.2" : "number")
                .font(.system(size: min(channelIconSize, 24)))
                .foregroundStyle(RipcordTheme.muted)
                .frame(width: 24)
                .accessibilityHidden(true)
            Text(channel.name).font(.body.weight(.medium))
                .foregroundStyle(RipcordTheme.text)
                .multilineTextAlignment(.leading)
            if channel.private {
                Image(systemName: "lock.fill").font(.caption)
                    .foregroundStyle(RipcordTheme.muted)
                    .accessibilityLabel("Private")
            }
            Spacer()
        }
        .padding(.horizontal, 8).padding(.vertical, 10)
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityHint(channel.kind == .voice ? "Voice channel" : "Text channel")

        if channel.kind == .text {
            NavigationLink(value: channel) { label }
                .buttonStyle(.plain)
                .accessibilityIdentifier("channel-\(channel.name)")
        } else {
            label.accessibilityIdentifier("channel-\(channel.name)")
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

/// Stands in for the chat until the messaging chunk lands.
struct ChatPlaceholderView: View {
    let channel: Channel

    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: "bubble.left.and.bubble.right")
                .font(.largeTitle).foregroundStyle(RipcordTheme.muted)
                .accessibilityHidden(true)
            Text("Welcome to #\(channel.name)").font(.title3.bold())
            if let topic = channel.topic, !topic.isEmpty {
                Text(topic).foregroundStyle(RipcordTheme.muted)
            }
            Text("Messages arrive in the next version of the app.")
                .font(.callout).foregroundStyle(RipcordTheme.muted)
                .accessibilityIdentifier("chatPlaceholder")
        }
        .multilineTextAlignment(.center)
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(RipcordTheme.background)
        .navigationTitle("#\(channel.name)")
        .navigationBarTitleDisplayMode(.inline)
    }
}
