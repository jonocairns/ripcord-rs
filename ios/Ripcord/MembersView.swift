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
        case .online: RipcordTheme.palette.online
        case .away, .idle: RipcordTheme.palette.away
        case .offline, .unknown: RipcordTheme.palette.secondary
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
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var search = ""
    @State private var renaming = false
    @State private var name = ""
    @State private var leaving = false
    @State private var resetTarget: Int64?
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
                            if let failure {
                                Label(failure, systemImage: "exclamationmark.triangle")
                                    .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.danger)
                                    .listRowBackground(RipcordTheme.palette.dangerSurface)
                            }
                        } header: {
                            Text(room.name).font(RipcordTheme.Typography.heading).textCase(nil)
                                .foregroundStyle(RipcordTheme.palette.heading)
                                .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 3)
                        }
                        .listRowBackground(RipcordTheme.palette.raised)
                        section("Members", members, state: state)
                    } else if blockedOnly {
                        let blocked = members.filter { state.blockedUserIds.contains($0.id) }
                        if blocked.isEmpty {
                            MemberEmptyState(title: "No blocked members")
                        }
                        ForEach(blocked, id: \.id) { member in
                            row(member, state: state)
                        }.listRowBackground(RipcordTheme.palette.raised)
                    } else {
                        if let topic = room?.welcomeTopic {
                            Section {
                                Text(topic).font(RipcordTheme.Typography.message)
                                    .foregroundStyle(RipcordTheme.palette.body)
                            } header: {
                                Text("Channel topic").memberSectionStyle()
                            }
                            .listRowBackground(RipcordTheme.palette.raised)
                        }
                        let groups = MemberGroups(members)
                        section("Online", groups.online, state: state)
                        section("Away", groups.away, state: state)
                        section("Offline", groups.offline, state: state)
                        if members.allSatisfy(\.banned) {
                            MemberEmptyState(title: "No members", search: search)
                        }
                    }
                }
                .memberListStyle()
                .navigationDestination(item: $resetTarget) { id in
                    if let member = session.directory.byId[id] {
                        OwnerResetView(session: session, member: member)
                    } else {
                        Text("This member is no longer on the server.")
                    }
                }
                .safeAreaInset(edge: .top, spacing: 0) {
                    if destination == nil && !blockedOnly { MemberSearch(text: $search) }
                }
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
        .tint(RipcordTheme.palette.danger)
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
                Text("\(title) · \(members.count)")
                    .memberSectionStyle()
                    .accessibilityLabel("\(title) — \(members.count)")
            }
            .listRowBackground(RipcordTheme.palette.raised)
        }
    }

    private func row(_ member: Member, state: ClientState) -> some View {
        let blocked = state.blockedUserIds.contains(member.id)
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: RipcordTheme.Space.xs))
            : AnyLayout(HStackLayout(spacing: RipcordTheme.Space.xs))
        return layout {
            MemberLabel(session: session, member: member, blocked: blocked)
            if state.supportsDirects, member.id != state.me.id {
                if !dynamicTypeSize.isAccessibilitySize { Spacer(minLength: 0) }
                HStack(spacing: RipcordTheme.Space.xs) {
                    if dynamicTypeSize.isAccessibilitySize { Spacer(minLength: 0) }
                    if destination != .peer(member.id), session.client?.canSendDirect(peerId: member.id) == true {
                        Button { open(.peer(member.id)) } label: {
                            Image(systemName: "bubble.left")
                                .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                                .contentShape(Rectangle())
                        }
                        .accessibilityLabel("Message \(member.name)")
                        .accessibilityIdentifier("messageMember-\(member.name)")
                    }
                    BlockButton(session: session, member: member, blocked: blocked)
                }
            }
            if member.id != state.me.id, session.client?.isOwner() == true {
                Button {
                    resetTarget = member.id
                } label: {
                    Image(systemName: "key")
                        .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                }
                .accessibilityLabel("Account access for \(member.name)")
            }
        }.buttonStyle(.borderless)
    }
}

struct MemberLabel: View {
    let session: SessionModel
    let member: Member
    let blocked: Bool
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let status = blocked ? "Blocked" : (member.banned ? "Banned" : member.status.label)
        let offline = member.status == .offline || member.status == .unknown
        let colors = RipcordTheme.palette
        HStack(spacing: RipcordTheme.Space.md) {
            MemberAvatar(
                name: session.directory.profileNames[member.id] ?? member.name, userId: member.id,
                imageURL: member.avatar.flatMap(session.url(of:))
            )
            .overlay(alignment: .bottomTrailing) {
                if !blocked && !member.banned {
                    PresenceDot(color: member.status.color, background: colors.raised)
                }
            }
            VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                Text(member.name).font(RipcordTheme.Typography.navigation)
                    .foregroundStyle(offline ? colors.secondary : colors.body)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 2).truncationMode(.middle)
                Text(status).font(RipcordTheme.Typography.timestamp)
                    .foregroundStyle(blocked || member.banned ? colors.silenced : colors.secondary)
            }
        }
        .multilineTextAlignment(.leading)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(member.name), \(status)")
        .accessibilityIdentifier("member-\(member.name)")
    }
}

extension View {
    func memberSectionStyle() -> some View {
        self.font(RipcordTheme.Typography.section)
            .foregroundStyle(RipcordTheme.palette.secondary)
            .textCase(nil)
    }

    func memberListStyle() -> some View {
        self.font(RipcordTheme.Typography.navigation)
            .environment(\.defaultMinListRowHeight, RipcordTheme.Size.touch)
            .listSectionSpacing(RipcordTheme.Space.lg)
            .contentMargins(.top, RipcordTheme.Space.sm, for: .scrollContent)
            .scrollDismissesKeyboard(.interactively)
            .scrollContentBackground(.hidden)
            .background(RipcordTheme.palette.navigation)
            .toolbarBackground(RipcordTheme.palette.navigation, for: .navigationBar)
            .toolbarBackground(.visible, for: .navigationBar)
    }

    func memberFieldStyle() -> some View {
        let outline = RoundedRectangle(cornerRadius: RipcordTheme.Radius.control)
        return self.font(RipcordTheme.Typography.input)
            .foregroundStyle(RipcordTheme.palette.body)
            .padding(.horizontal, RipcordTheme.Space.md)
            .frame(minHeight: RipcordTheme.Size.touch)
            .background(RipcordTheme.palette.raised, in: outline)
            .overlay(outline.strokeBorder(RipcordTheme.palette.border))
    }
}

struct MemberEmptyState: View {
    let title: String
    var search = ""

    var body: some View {
        ContentUnavailableView {
            Label(search.isEmpty ? title : "No results for “\(search)”",
                  systemImage: search.isEmpty ? "person.2" : "magnifyingglass")
                .font(RipcordTheme.Typography.title).foregroundStyle(RipcordTheme.palette.secondary)
        }
        .listRowBackground(Color.clear)
    }
}

struct MemberSearch: View {
    @Binding var text: String

    var body: some View {
        HStack(spacing: RipcordTheme.Space.sm) {
            Image(systemName: "magnifyingglass").foregroundStyle(RipcordTheme.palette.secondary)
                .accessibilityHidden(true)
            TextField(
                "Find a member", text: $text,
                prompt: Text("Find a member").foregroundColor(RipcordTheme.palette.secondary)
            )
            .frame(minHeight: RipcordTheme.Size.touch)
            .autocorrectionDisabled().textInputAutocapitalization(.never)
            .submitLabel(.search)
            .accessibilityIdentifier("memberSearch")
            if !text.isEmpty {
                Button { text = "" } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(RipcordTheme.palette.secondary)
                        .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }.accessibilityLabel("Clear search")
            }
        }
        .memberFieldStyle()
        .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.sm)
        .background(RipcordTheme.palette.navigation)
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
                Button { change(false) } label: {
                    Text("Unblock").font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.accent)
                        .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Unblock \(member.name)")
                .accessibilityIdentifier("unblock-\(member.name)")
            } else {
                Menu {
                    Button("Block", systemImage: "hand.raised", role: .destructive) { confirming = true }
                } label: {
                    Image(systemName: "ellipsis").foregroundStyle(RipcordTheme.palette.secondary)
                        .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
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
