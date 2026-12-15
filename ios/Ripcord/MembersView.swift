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
    let destination: ChatDestination
    let open: (ChatDestination) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var renaming = false
    @State private var name = ""
    @State private var leaving = false
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            if let state = session.state, let room = destination.room(in: state) {
                let groups = MemberGroups(state.members.filter { room.memberIds?.contains($0.id) ?? true })
                List {
                    if let ids = room.memberIds {
                        Section {
                            NavigationLink {
                                DirectPicker(session: session, including: ids, open: open)
                            } label: {
                                Label("Add people", systemImage: "person.badge.plus")
                            }
                            .disabled(ids.count >= 10)
                            .accessibilityIdentifier("addPeople")
                            if case .group(let id) = destination {
                                groupControls(id, state: state)
                            }
                        }.listRowBackground(RipcordTheme.surface)
                    }
                    section("Online", groups.online)
                    section("Away", groups.away)
                    section("Offline", groups.offline)
                    if let failure { Text(failure).foregroundStyle(RipcordTheme.danger) }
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
    }

    @ViewBuilder private func groupControls(_ id: Int64, state: ClientState) -> some View {
        Button("Rename group", systemImage: "pencil") {
            name = state.directs.first { $0.id == id }?.name ?? ""
            renaming = true
        }
        .alert("Rename group", isPresented: $renaming) {
            TextField("Group name", text: $name)
            Button("Cancel", role: .cancel) {}
            Button("Save") {
                let proposed = name.trimmingCharacters(in: .whitespacesAndNewlines)
                Task {
                    do {
                        _ = try await session.client?.renameGroup(
                            channelId: id, name: proposed.isEmpty ? nil : proposed)
                        failure = nil
                    } catch { failure = SessionModel.message(for: error) }
                }
            }
        } message: {
            Text("Leave blank to use the participants’ names.")
        }
        Button("Leave group", systemImage: "rectangle.portrait.and.arrow.right", role: .destructive) {
            leaving = true
        }
        .confirmationDialog("Leave group?", isPresented: $leaving, titleVisibility: .visible) {
            Button("Leave", role: .destructive) {
                Task {
                    do { try await session.client?.leaveGroup(channelId: id) } catch {
                        failure = SessionModel.message(for: error)
                    }
                }
            }
        } message: {
            Text("You'll lose access to this conversation and its history on every device.")
        }
    }

    /// A group with its count, left out when empty.
    @ViewBuilder private func section(_ title: String, _ members: [Member]) -> some View {
        if !members.isEmpty {
            Section {
                ForEach(members, id: \.id) { member in
                    HStack {
                        row(member)
                        if let state = session.state, state.supportsDirects, member.id != state.me.id {
                            Spacer()
                            if destination != .peer(member.id) {
                                Button("Message", systemImage: "bubble.left") { open(.peer(member.id)) }
                                    .labelStyle(.iconOnly)
                                    .disabled(session.client?.canSendDirect(peerId: member.id) != true)
                                    .accessibilityIdentifier("messageMember-\(member.name)")
                            }
                            BlockButton(session: session, member: member)
                        }
                    }.buttonStyle(.borderless)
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
