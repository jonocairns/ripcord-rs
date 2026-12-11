import SwiftUI

/// The server's members grouped online, away (idle included), and offline,
/// each by name. Banned members are left out.
struct MemberGroups: Equatable {
    var online: [Member] = []
    var away: [Member] = []
    var offline: [Member] = []

    init(_ members: [Member]) {
        let sorted = members.filter { !$0.banned }
            .sorted { $0.name.localizedLowercase < $1.name.localizedLowercase }
        for member in sorted {
            switch member.status {
            case .offline, .unknown: offline.append(member)
            case .away, .idle: away.append(member)
            case .online: online.append(member)
            }
        }
    }
}

extension PresenceStatus {
    var label: String {
        switch self {
        case .online: "online"
        case .away: "away"
        case .idle: "idle"
        case .offline, .unknown: "offline"
        }
    }

    var color: Color {
        switch self {
        case .online: RipcordTheme.online
        case .away, .idle: RipcordTheme.away
        case .offline, .unknown: RipcordTheme.muted
        }
    }
}

/// The member list, opened from a chat.
struct MembersView: View {
    let session: SessionModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let groups = MemberGroups(session.state?.members ?? [])
        NavigationStack {
            List {
                section("Online", groups.online)
                section("Away", groups.away)
                section("Offline", groups.offline)
            }
            .scrollContentBackground(.hidden)
            .background(RipcordTheme.background)
            .navigationTitle("Members")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }.accessibilityIdentifier("closeMembers")
                }
            }
        }
    }

    /// A group with its count, left out when empty.
    @ViewBuilder private func section(_ title: String, _ members: [Member]) -> some View {
        if !members.isEmpty {
            Section {
                ForEach(members, id: \.id) { member in
                    row(member)
                }
            } header: {
                Text("\(title) — \(members.count)")
                    .font(.caption.weight(.semibold)).foregroundStyle(RipcordTheme.muted)
            }
            .listRowBackground(RipcordTheme.surface)
        }
    }

    private func row(_ member: Member) -> some View {
        HStack(spacing: 12) {
            MemberAvatar(
                name: member.name, userId: member.id,
                imageURL: member.avatar.flatMap(session.url(of:))
            )
            .overlay(alignment: .bottomTrailing) {
                Circle().fill(member.status.color)
                    .frame(width: 12, height: 12)
                    .overlay(Circle().stroke(RipcordTheme.surface, lineWidth: 2))
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(member.name).font(.body.weight(.medium)).foregroundStyle(RipcordTheme.text)
                Text(member.status.label).font(.caption).foregroundStyle(RipcordTheme.muted)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(member.name), \(member.status.label)")
        .accessibilityIdentifier("member-\(member.name)")
    }
}
