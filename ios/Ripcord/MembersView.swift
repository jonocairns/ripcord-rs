import SwiftUI

struct MemberDirectory {
    let all: [Member]
    let byId: [Int64: Member]
    let directNames: [Int64: String]
    /// Keep the disambiguating suffix out of avatar initials and server channels.
    let profileNames: [Int64: String]

    init(_ members: [Member]) {
        all = members.distinguishingNames()
        byId = Dictionary(uniqueKeysWithValues: all.map { ($0.id, $0) })
        directNames = byId.mapValues(\.name)
        profileNames = Dictionary(uniqueKeysWithValues: members.map { ($0.id, $0.name) })
    }
}

extension Array where Element == Member {
    /// Resolve duplicates across the whole directory before filtering. The same
    /// name must identify the same person in search, chips and confirmations.
    func distinguishingNames() -> [Member] {
        let counts = reduce(into: [String: Int]()) { counts, member in
            counts[member.name.localizedLowercase, default: 0] += 1
        }
        return map { member in
            var display = member
            if counts[member.name.localizedLowercase] != 1 {
                display.name += " #\(member.id)"
            }
            return display
        }
    }
}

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

/// Opened from a chat or directly from the server menu.
struct MembersView: View {
    let session: SessionModel
    var destination: ChatDestination? = nil
    var blockedOnly = false
    let open: (ChatDestination) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var search = ""
    @State private var renaming = false
    @State private var name = ""
    @State private var leaving = false
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            if let state = session.state {
                let room = destination?.room(in: state, directory: session.directory)
                let ids = room?.memberIds
                let participants = ids?.compactMap { session.directory.byId[$0] } ?? session.directory.all
                let members = participants.filter {
                    search.isEmpty || $0.name.localizedStandardContains(search)
                }
                List {
                    if let room, let ids {
                        Section {
                            NavigationLink {
                                DirectPicker(session: session, including: ids, open: open)
                            } label: {
                                Label("Start new group", systemImage: "person.2.badge.plus")
                            }
                            .disabled(ids.count >= 10 || members.contains(where: \.banned)
                                || session.client?.hasPermission(permission: .sendMessages) != true)
                            .accessibilityHint("Starts a separate group without sharing previous messages")
                            .accessibilityIdentifier("startNewGroup")
                            if case .group(let id) = destination {
                                groupControls(id, state: state)
                            }
                        } header: {
                            Text(room.name).font(.title3.weight(.semibold)).textCase(nil)
                                .foregroundStyle(RipcordTheme.text).lineLimit(3)
                        }
                        .listRowBackground(RipcordTheme.surface)
                        Section("Members") {
                            ForEach(members, id: \.id) { member in
                                row(member, state: state)
                            }
                        }.listRowBackground(RipcordTheme.surface)
                    } else if blockedOnly {
                        let blocked = members.filter { state.blockedUserIds.contains($0.id) }
                        if blocked.isEmpty {
                            ContentUnavailableView("No blocked members", systemImage: "person.2")
                                .listRowBackground(Color.clear)
                        }
                        ForEach(blocked, id: \.id) { member in
                            row(member, state: state)
                        }.listRowBackground(RipcordTheme.surface)
                    } else {
                        let groups = MemberGroups(members)
                        section("Online", groups.online, state: state)
                        section("Away", groups.away, state: state)
                        section("Offline", groups.offline, state: state)
                        if !search.isEmpty && members.allSatisfy(\.banned) {
                            ContentUnavailableView.search(text: search).listRowBackground(Color.clear)
                        }
                    }
                    if let failure { Text(failure).foregroundStyle(RipcordTheme.danger) }
                }
                .safeAreaInset(edge: .top) {
                    if destination == nil && !blockedOnly { MemberSearch(text: $search) }
                }
                .scrollContentBackground(.hidden)
                .background(RipcordTheme.background)
                .navigationTitle(ids != nil ? "Conversation details" : (blockedOnly ? "Blocked members" : "Members"))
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
    @ViewBuilder private func section(_ title: String, _ members: [Member], state: ClientState) -> some View {
        if !members.isEmpty {
            Section {
                ForEach(members, id: \.id) { member in
                    row(member, state: state)
                }
            } header: {
                Text("\(title) — \(members.count)")
                    .font(.caption.weight(.semibold)).foregroundStyle(RipcordTheme.muted)
            }
            .listRowBackground(RipcordTheme.surface)
        }
    }

    private func row(_ member: Member, state: ClientState) -> some View {
        let blocked = state.blockedUserIds.contains(member.id)
        return HStack(spacing: 4) {
            MemberLabel(session: session, member: member, blocked: blocked)
            Spacer(minLength: 0)
            if state.supportsDirects, member.id != state.me.id {
                if destination != .peer(member.id), session.client?.canSendDirect(peerId: member.id) == true {
                    Button { open(.peer(member.id)) } label: {
                        Image(systemName: "bubble.left").frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Message \(member.name)")
                    .accessibilityIdentifier("messageMember-\(member.name)")
                }
                BlockButton(session: session, member: member, blocked: blocked)
            }
        }.buttonStyle(.borderless)
    }
}

struct MemberLabel: View {
    let session: SessionModel
    let member: Member
    let blocked: Bool

    var body: some View {
        let status = blocked ? "Blocked" : (member.banned ? "Banned" : member.status.label)
        HStack(spacing: 12) {
            MemberAvatar(
                name: session.directory.profileNames[member.id] ?? member.name, userId: member.id,
                imageURL: member.avatar.flatMap(session.url(of:))
            )
            .overlay(alignment: .bottomTrailing) {
                if !blocked && !member.banned {
                    Circle().fill(member.status.color)
                        .frame(width: 12, height: 12)
                        .overlay(Circle().stroke(RipcordTheme.surface, lineWidth: 2))
                }
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(member.name).font(.body.weight(.medium)).foregroundStyle(RipcordTheme.text)
                    .lineLimit(2).truncationMode(.middle)
                Text(status).font(.caption).foregroundStyle(RipcordTheme.muted)
            }
        }
        .multilineTextAlignment(.leading)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(member.name), \(status)")
        .accessibilityIdentifier("member-\(member.name)")
    }
}

struct MemberSearch: View {
    @Binding var text: String

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").accessibilityHidden(true)
            TextField(
                "Find a member", text: $text,
                prompt: Text("Find a member").foregroundColor(RipcordTheme.muted)
            )
            .foregroundStyle(RipcordTheme.text)
            .autocorrectionDisabled().textInputAutocapitalization(.never)
            .submitLabel(.search)
            .accessibilityIdentifier("memberSearch")
            if !text.isEmpty {
                Button { text = "" } label: {
                    Image(systemName: "xmark.circle.fill").frame(width: 44, height: 44)
                }.accessibilityLabel("Clear search")
            }
        }
        .foregroundStyle(RipcordTheme.muted)
        .padding(.leading, 12).frame(minHeight: 44)
        .background(RipcordTheme.raised, in: RoundedRectangle(cornerRadius: 14))
        .padding(.horizontal, 16).padding(.vertical, 8)
        .background(RipcordTheme.background)
    }
}

struct BlockButton: View {
    let session: SessionModel
    let member: Member
    let blocked: Bool
    @State private var confirming = false
    @State private var failure: String?

    var body: some View {
        Group {
            if blocked {
                Button("Unblock") { change(false) }
                    .font(.callout.weight(.medium)).foregroundStyle(RipcordTheme.accent)
                    .frame(minHeight: 44)
                    .accessibilityLabel("Unblock \(member.name)")
                    .accessibilityIdentifier("unblock-\(member.name)")
            } else {
                Menu {
                    Button("Block", systemImage: "hand.raised", role: .destructive) { confirming = true }
                } label: {
                    Image(systemName: "ellipsis").frame(width: 44, height: 44)
                        .foregroundStyle(RipcordTheme.muted)
                }
                .accessibilityLabel("More actions for \(member.name)")
                .accessibilityIdentifier("memberActions-\(member.name)")
            }
        }
        .alert("Block \(member.name)?", isPresented: $confirming) {
            Button("Cancel", role: .cancel) {}
            Button("Block member", role: .destructive) { change(true) }
        } message: {
            Text("You won’t be able to message each other or start new groups together. Existing groups won’t change.")
        }
        .alert(
            "Couldn't change block",
            isPresented: Binding(get: { failure != nil }, set: { if !$0 { failure = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(failure ?? "")
        }
    }

    private func change(_ blocked: Bool) {
        guard let client = session.client else { return }
        Task {
            do { try await client.setDirectBlock(userId: member.id, blocked: blocked) } catch {
                failure = SessionModel.message(for: error)
            }
        }
    }
}
