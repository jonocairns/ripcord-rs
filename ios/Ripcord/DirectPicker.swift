import SwiftUI

/// The same picker starts a draft or a new group. From Add people, the
/// existing participants stay selected; nothing else follows the new group.
struct DirectPicker: View {
    let session: SessionModel
    var including: [Int64]? = nil
    let open: (ChatDestination) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var search = ""
    @State private var picked: Set<Int64> = []
    @State private var name = ""
    @State private var submitting = false
    @State private var created: Int64?
    @State private var failure: String?

    var body: some View {
        if let state = session.state, state.supportsDirects {
            let original = Set(including ?? []).subtracting([state.me.id])
            let selected = original.union(picked)
            let group = including != nil || selected.count > 1
            let eligible = selected.allSatisfy { session.client?.canSendDirect(peerId: $0) == true }
            let members = state.members.filter {
                !$0.banned && $0.id != state.me.id
            }.sorted { a, b in
                if (a.status == .online) != (b.status == .online) { return a.status == .online }
                return a.name.localizedStandardCompare(b.name) == .orderedAscending
            }
            List {
                ForEach(members, id: \.id) { member in
                    if search.isEmpty || member.name.localizedCaseInsensitiveContains(search) {
                        HStack {
                            recipient(member, selected: selected, original: original, state: state)
                            BlockButton(session: session, member: member)
                        }
                        .buttonStyle(.borderless)
                        .listRowBackground(RipcordTheme.surface)
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(RipcordTheme.background)
            .searchable(text: $search, prompt: "Find a member")
            .navigationTitle(including == nil ? "New message" : "Add people")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if including == nil {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { dismiss() }
                    }
                }
            }
            .safeAreaInset(edge: .bottom) {
                VStack(alignment: .leading, spacing: 10) {
                    if selected.isEmpty {
                        Text("Choose up to 9 people.").foregroundStyle(RipcordTheme.muted)
                    } else {
                        let names = state.members.filter { selected.contains($0.id) }.map(\.name)
                        Text("To: \(names.joined(separator: ", "))").accessibilityIdentifier("recipients")
                    }
                    if group {
                        TextField("Group name (optional)", text: $name).textFieldStyle(.roundedBorder)
                            .accessibilityIdentifier("groupName")
                        Text("A new group starts with no message history.")
                            .font(.caption).foregroundStyle(RipcordTheme.muted)
                    }
                    if !eligible || failure != nil {
                        Text(failure ?? "A selected member is unavailable.")
                            .foregroundStyle(RipcordTheme.danger)
                    }
                    Button {
                        start(selected.sorted())
                    } label: {
                        Text(group ? "Start new group" : "Message").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent).foregroundStyle(RipcordTheme.onAccent)
                    .disabled(
                        !eligible || selected.count < (group ? 2 : 1) || selected.count > 9
                            || selected == original || session.status != .connected
                    )
                    .accessibilityIdentifier("confirmRecipients")
                }
                .font(.callout).padding().background(RipcordTheme.sidebar)
            }
            .disabled(submitting || created != nil)
            .interactiveDismissDisabled(submitting)
            // The membership event and create reply can arrive in either order.
            .onChange(of: created.flatMap { id in state.directs.first { $0.id == id }?.id }) { _, id in
                if let id { open(.group(id)) }
            }
        }
    }

    private func recipient(_ member: Member, selected: Set<Int64>, original: Set<Int64>, state: ClientState)
        -> some View
    {
        let checked = selected.contains(member.id)
        return Button {
            if checked { picked.remove(member.id) } else { picked.insert(member.id) }
            failure = nil
        } label: {
            HStack(spacing: 10) {
                Image(systemName: checked ? "checkmark.circle.fill" : "circle")
                MemberAvatar(
                    name: member.name, userId: member.id,
                    imageURL: member.avatar.flatMap(session.url(of:)))
                VStack(alignment: .leading) {
                    Text(member.name).foregroundStyle(RipcordTheme.text)
                    Text(member.status.label).font(.caption).foregroundStyle(RipcordTheme.muted)
                }
                Spacer()
            }.contentShape(Rectangle())
        }
        .disabled(
            original.contains(member.id)
                || (!checked && (selected.count >= 9 || state.blockedUserIds.contains(member.id)))
        )
        .accessibilityAddTraits(checked ? .isSelected : [])
        .accessibilityIdentifier("recipient-\(member.name)")
    }

    private func start(_ ids: [Int64]) {
        guard let client = session.client, !submitting else { return }
        if ids.count == 1 {
            open(.peer(ids[0]))
            return
        }
        submitting = true
        failure = nil
        Task {
            defer { submitting = false }
            do {
                let group = try await client.createGroup(userIds: ids, name: name.isEmpty ? nil : name)
                created = group.id
            } catch {
                failure = SessionModel.message(for: error)
            }
        }
    }
}

/// Also available in the picker so unblocking doesn't require any channels
/// or an existing conversation with this member.
struct BlockButton: View {
    let session: SessionModel
    let member: Member
    @State private var confirming = false
    @State private var failure: String?

    var body: some View {
        let blocked = session.state?.blockedUserIds.contains(member.id) == true
        Button(blocked ? "Unblock" : "Block") {
            if blocked { change(false) } else { confirming = true }
        }
        .font(.callout)
        .accessibilityIdentifier("\(blocked ? "unblock" : "block")-\(member.name)")
        .confirmationDialog("Block \(member.name)?", isPresented: $confirming, titleVisibility: .visible) {
            Button("Block member", role: .destructive) { change(true) }
        } message: {
            Text(
                "You won't be able to message each other or start new groups together. Existing groups are unaffected."
            )
        }
        .alert(
            "Couldn't change block",
            isPresented: Binding(
                get: { failure != nil }, set: { if !$0 { failure = nil } })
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
