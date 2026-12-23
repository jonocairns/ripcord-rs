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

extension Member: Identifiable {}

/// Opened from a chat or directly from the server menu.
struct MembersView: View {
    private enum Next {
        case message(Int64), account(Int64)
    }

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
    @State private var selected: Member?
    @State private var next: Next?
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
                        }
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
                .listSectionSpacing(RipcordTheme.Space.sm)
                .sheet(item: $selected, onDismiss: finishAction) { target in
                    if let member = session.directory.byId[target.id], let current = session.state {
                        MemberSheet(session: session, member: member, state: current,
                                    canMessage: canMessage(member), message: {
                            next = .message(member.id)
                            selected = nil
                        }, account: {
                            next = .account(member.id)
                            selected = nil
                        })
                    } else {
                        Text("This member is no longer on the server.")
                    }
                }
                .navigationDestination(item: $resetTarget) { id in
                    if let member = session.directory.byId[id], session.client?.isOwner() == true {
                        OwnerResetView(session: session, member: member)
                    } else {
                        Text("Account access is no longer available.")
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

    // Finish dismissing the member sheet before pushing an editor or closing the directory.
    private func finishAction() {
        switch next {
        case .message(let id): open(.peer(id))
        case .account(let id): resetTarget = id
        case nil: break
        }
        next = nil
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
                    .listRowInsets(EdgeInsets(top: 0, leading: RipcordTheme.Space.sm, bottom: 0, trailing: 0))
                    .accessibilityLabel("\(title) — \(members.count)")
            }
        }
    }

    private func canMessage(_ member: Member) -> Bool {
        destination != .peer(member.id) && session.client?.canSendDirect(peerId: member.id) == true
    }

    private func row(_ member: Member, state: ClientState) -> some View {
        let blocked = state.blockedUserIds.contains(member.id)
        let label = MemberLabel(session: session, member: member, blocked: blocked, surface: .directory)
        return Group {
            if member.id != state.me.id, state.supportsDirects || session.client?.isOwner() == true {
                let message = canMessage(member)
                Button { selected = member } label: {
                    HStack(spacing: RipcordTheme.Space.md) {
                        label
                        Spacer(minLength: message ? RipcordTheme.Size.touch : 0)
                        Image(systemName: "chevron.right").font(RipcordTheme.Typography.section)
                            .foregroundStyle(RipcordTheme.palette.secondary).accessibilityHidden(true)
                    }
                    .frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
                }
                .accessibilityHint("Shows member actions")
                .accessibilityIdentifier("member-\(member.name)")
                .overlay(alignment: .trailing) {
                    if message {
                        Button { open(.peer(member.id)) } label: {
                            Image(systemName: "bubble.left").font(RipcordTheme.Typography.message)
                                .foregroundStyle(RipcordTheme.palette.body)
                                .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                                .contentShape(Rectangle())
                        }
                        .padding(.trailing, RipcordTheme.Space.xl)
                        .accessibilityLabel("Message \(member.name)")
                        .accessibilityIdentifier("messageMember-\(member.name)")
                    }
                }
            } else { label }
        }
        .buttonStyle(.plain)
        .listRowInsets(EdgeInsets(top: RipcordTheme.Space.sm, leading: RipcordTheme.Space.sm,
                                 bottom: RipcordTheme.Space.sm, trailing: RipcordTheme.Space.sm))
        .listRowSeparator(.hidden)
        .listRowBackground(Color.clear)
    }
}

struct MemberLabel: View {
    enum Surface { case picker, directory, sheet }

    let session: SessionModel
    let member: Member
    let blocked: Bool
    var surface: Surface = .picker
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var sheetAvatar = RipcordTheme.Size.avatar * 1.8

    var body: some View {
        let status = blocked ? "Blocked" : (member.banned ? "Banned" : member.status.label)
        let offline = member.status == .offline || member.status == .unknown
        let colors = RipcordTheme.palette
        let sheet = surface == .sheet
        let background = sheet ? colors.chat : (surface == .directory ? colors.navigation : colors.raised)
        HStack(spacing: RipcordTheme.Space.md) {
            MemberAvatar(
                name: session.directory.profileNames[member.id] ?? member.name, userId: member.id,
                imageURL: member.avatar.flatMap(session.url(of:)), diameter: sheet ? min(sheetAvatar, 88) : nil
            )
            .overlay(alignment: .bottomTrailing) {
                if !blocked && !member.banned {
                    PresenceDot(color: member.status.color, background: background)
                }
            }
            VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                Text(member.name).font(sheet ? .title2.bold() : RipcordTheme.Typography.navigation)
                    .foregroundStyle(sheet ? colors.heading : (offline ? colors.secondary : colors.body))
                    .lineLimit(sheet || dynamicTypeSize.isAccessibilitySize ? nil : 2).truncationMode(.middle)
                Text(status).font(sheet ? RipcordTheme.Typography.navigation : RipcordTheme.Typography.timestamp)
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

private struct MemberSheet: View {
    let session: SessionModel
    let member: Member
    let state: ClientState
    let canMessage: Bool
    let message: () -> Void
    let account: () -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var height: CGFloat = 340

    var body: some View {
        let p = RipcordTheme.palette
        let blocked = state.blockedUserIds.contains(member.id)
        ScrollView {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                MemberLabel(session: session, member: member, blocked: blocked, surface: .sheet)
                    .accessibilityAddTraits(.isHeader)
                if blocked && state.supportsDirects {
                    VStack(alignment: .leading, spacing: RipcordTheme.Space.sm) {
                        BlockButton(session: session, member: member, blocked: true, dismissSheet: dismiss)
                        Text("You can’t message each other or start new groups together.")
                            .font(RipcordTheme.Typography.caption).foregroundStyle(p.secondary)
                            .padding(.horizontal, RipcordTheme.Space.lg)
                    }
                } else if canMessage {
                    Button(action: message) { MemberActionLabel(title: "Message", icon: "bubble.left") }
                        .accessibilityLabel("Message \(member.name)")
                        .accessibilityIdentifier("sheetMessage")
                }
                if session.client?.isOwner() == true {
                    VStack(alignment: .leading, spacing: RipcordTheme.Space.sm) {
                        Text("Server owner").memberSectionStyle().padding(.leading, RipcordTheme.Space.lg)
                        Button(action: account) {
                            MemberActionLabel(title: "Account access", icon: "key",
                                              detail: "Reset password or two-factor sign-in")
                        }
                        .accessibilityLabel("Account access for \(member.name)")
                        .accessibilityHint("Reset password or two-factor sign-in")
                        .accessibilityIdentifier("accountAccess")
                    }
                }
                if !blocked && state.supportsDirects {
                    BlockButton(session: session, member: member, blocked: false, dismissSheet: dismiss)
                }
            }
            .buttonStyle(.plain)
            .padding(.top, RipcordTheme.Space.xl).padding(.horizontal, RipcordTheme.Space.lg)
            .padding(.bottom, RipcordTheme.Space.lg)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .presentationBackground(p.chat).presentationDragIndicator(.visible)
        .presentationDetents(typeSize.isAccessibilitySize ? [.large] : [.height(height), .large])
    }
}

private struct MemberActionLabel: View {
    let title: String
    let icon: String
    var detail: String?
    var color = RipcordTheme.palette.body

    var body: some View {
        HStack(spacing: RipcordTheme.Space.md) {
            Image(systemName: icon).frame(width: RipcordTheme.Space.xl).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                Text(title)
                if let detail {
                    Text(detail).font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.secondary)
                }
            }
            Spacer(minLength: 0)
            if detail != nil {
                Image(systemName: "chevron.right").font(RipcordTheme.Typography.section)
                    .foregroundStyle(RipcordTheme.palette.secondary).accessibilityHidden(true)
            }
        }
        .font(RipcordTheme.Typography.message.weight(.medium)).foregroundStyle(color)
        .multilineTextAlignment(.leading)
        .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.md)
        .frame(minHeight: RipcordTheme.Size.touch + RipcordTheme.Space.sm)
        .background(RipcordTheme.palette.raised, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
        .contentShape(Rectangle())
    }
}

struct BlockButton: View {
    let session: SessionModel
    let member: Member
    let blocked: Bool
    var dismissSheet: DismissAction?
    @State private var confirming = false
    @State private var failure: String?

    var body: some View {
        Group {
            if blocked {
                Button { change(false) } label: {
                    if dismissSheet != nil {
                        MemberActionLabel(title: "Unblock", icon: "hand.raised.slash", color: RipcordTheme.palette.accent)
                    } else {
                        Text("Unblock").font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.accent)
                            .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                            .contentShape(Rectangle())
                    }
                }
                .accessibilityLabel("Unblock \(member.name)")
                .accessibilityIdentifier("unblock-\(member.name)")
            } else {
                Button(role: .destructive) { confirming = true } label: {
                    MemberActionLabel(title: "Block", icon: "hand.raised", color: RipcordTheme.palette.danger)
                }
                .accessibilityLabel("Block \(member.name)")
                .accessibilityIdentifier("block-\(member.name)")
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
            do {
                try await client.setDirectBlock(userId: member.id, blocked: blocked)
                dismissSheet?()
            } catch {
                failure = SessionModel.message(for: error)
            }
        }
    }
}
