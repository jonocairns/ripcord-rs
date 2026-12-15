import SwiftUI

/// Existing participants are fixed when starting a group from a conversation.
/// Only new picks can be removed, in the list or from the recipient strip.
struct DirectPicker: View {
    let session: SessionModel
    var including: [Int64]? = nil
    let open: (ChatDestination) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var search = ""
    @FocusState private var searching: Bool
    @State private var picked: [Int64] = []
    @State private var name = ""
    @State private var submitting = false
    @State private var created: Int64?
    @State private var failure: String?

    var body: some View {
        if let state = session.state, state.supportsDirects {
            let original = Set(including ?? []).subtracting([state.me.id])
            let selected = original.union(picked)
            let members = state.members.distinguishingNames()
            VStack(spacing: 0) {
                MemberSearch(text: $search).focused($searching)
                results(state, members: members, original: original, full: selected.count >= 9)
                actions(state, members: members, selected: selected)
            }
            .background(RipcordTheme.background)
            .navigationTitle(including == nil ? "New message" : "Start new group")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if including == nil {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { dismiss() }
                    }
                }
            }
            .disabled(submitting || created != nil)
            .interactiveDismissDisabled(submitting)
            // The membership event and create reply can arrive in either order.
            .onChange(of: created.flatMap { id in state.directs.first { $0.id == id }?.id }) { _, id in
                if let id { open(.group(id)) }
            }
        }
    }

    private func results(_ state: ClientState, members: [Member], original: Set<Int64>, full: Bool) -> some View {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let matches = members.filter {
            $0.id != state.me.id && (query.isEmpty || $0.name.localizedStandardContains(query))
        }
        let locked = matches.filter { original.contains($0.id) }
        let groups = MemberGroups(matches.filter { !original.contains($0.id) })
        let available = groups.online + groups.away + groups.offline
        return List {
            if including != nil && query.isEmpty {
                Text("This starts a separate group. Previous messages stay here.")
                    .font(.body).foregroundStyle(RipcordTheme.text)
                    .listRowBackground(Color.clear)
            }
            if !locked.isEmpty {
                Section("Already in this conversation") {
                    ForEach(locked, id: \.id) { member in
                        let blocked = state.blockedUserIds.contains(member.id)
                        HStack {
                            MemberLabel(session: session, member: member, blocked: blocked)
                            Spacer()
                            if blocked { BlockButton(session: session, member: member, blocked: true) }
                            Image(systemName: "lock.fill").foregroundStyle(RipcordTheme.muted)
                                .accessibilityLabel("Included, can’t remove")
                        }
                        .buttonStyle(.borderless)
                    }
                }.listRowBackground(RipcordTheme.surface)
            }
            if !available.isEmpty {
                Section {
                    ForEach(available, id: \.id) { member in
                        if state.blockedUserIds.contains(member.id) {
                            HStack {
                                MemberLabel(session: session, member: member, blocked: true)
                                Spacer()
                                BlockButton(session: session, member: member, blocked: true)
                            }.buttonStyle(.borderless)
                        } else {
                            recipient(member, full: full)
                        }
                    }
                } header: {
                    if including != nil && query.isEmpty { Text("Choose more people") }
                }
                .listRowBackground(RipcordTheme.surface)
            } else if locked.isEmpty && !query.isEmpty {
                ContentUnavailableView.search(text: query).listRowBackground(Color.clear)
            } else if query.isEmpty {
                Text("No other members to choose from.").listRowBackground(Color.clear)
            }
        }
        .id(query)
        .textCase(nil)
        .listSectionSpacing(16)
        .contentMargins(.top, 8, for: .scrollContent)
        .scrollDismissesKeyboard(.interactively)
        .scrollContentBackground(.hidden)
    }

    private func recipient(_ member: Member, full: Bool) -> some View {
        let checked = picked.contains(member.id)
        return Button {
            if checked { picked.removeAll { $0 == member.id } } else { picked.append(member.id) }
            searching = false
            search = ""
            failure = nil
        } label: {
            HStack {
                MemberLabel(session: session, member: member, blocked: false)
                Spacer()
                Image(systemName: checked ? "checkmark.circle.fill" : "circle")
                    .font(.title2).foregroundStyle(checked ? RipcordTheme.accent : RipcordTheme.border)
            }.contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(full && !checked)
        .accessibilityLabel("\(member.name), \(member.status.label)")
        .accessibilityAddTraits(checked ? .isSelected : [])
        .accessibilityIdentifier("recipient-\(member.name)")
    }

    private func actions(_ state: ClientState, members: [Member], selected: Set<Int64>) -> some View {
        let group = including != nil || selected.count > 1
        let canSend = session.client?.hasPermission(permission: .sendMessages) == true
        let eligible = selected.allSatisfy { session.client?.canSendDirect(peerId: $0) == true }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let tooLong = group && trimmed.unicodeScalars.count > 64
        let ready = eligible && !tooLong && !picked.isEmpty && (!group || selected.count >= 2)
            && selected.count <= 9 && session.status == .connected
        let duplicate = group && !picked.isEmpty && state.directs.contains {
            $0.kind == .groupDirect && selected.union([state.me.id]) == Set($0.memberIds)
        }
        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                if selected.isEmpty {
                    Text(group ? "Choose at least 2 people." : "Choose up to 9 people.")
                        .foregroundStyle(RipcordTheme.muted)
                    Spacer()
                } else {
                    chips(members, fixed: selected.subtracting(picked).sorted())
                }
                Text("\(selected.count) of 9").font(.subheadline.weight(.medium)).monospacedDigit()
                    .foregroundStyle(RipcordTheme.muted).fixedSize()
                    .accessibilityLabel("\(selected.count) of 9 recipients")
            }
            if group {
                TextField(
                    "Group name (optional)", text: $name,
                    prompt: Text("Group name (optional)").foregroundColor(RipcordTheme.muted)
                )
                .textFieldStyle(.roundedBorder).submitLabel(.done)
                .accessibilityIdentifier("groupName")
                if duplicate && trimmed.isEmpty && eligible {
                    Text("You already have a group with these people. A name can help tell them apart.")
                        .font(.subheadline).foregroundStyle(RipcordTheme.muted)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("duplicateGroupHint")
                }
            }
            Group {
                if !canSend {
                    Text("You don’t have permission to send messages on this server.")
                } else if !selected.isDisjoint(with: state.blockedUserIds) {
                    Text("Unblock the selected member to include them.")
                } else if !eligible {
                    Text("A selected member is unavailable.")
                } else if tooLong {
                    Text("Use up to 64 characters for the group name.")
                } else if let failure {
                    Text(failure)
                }
            }.foregroundStyle(RipcordTheme.danger).fixedSize(horizontal: false, vertical: true)
            Button {
                start(selected.sorted())
            } label: {
                Text(group ? "Start new group" : "Message").frame(maxWidth: .infinity)
            }
            .controlSize(.large).buttonStyle(.borderedProminent)
            .foregroundStyle(ready ? RipcordTheme.onAccent : RipcordTheme.muted)
            .disabled(!ready)
            .accessibilityIdentifier("confirmRecipients")
        }
        .font(.callout).padding(.horizontal).padding(.vertical, 10).background(RipcordTheme.sidebar)
    }

    private func chips(_ members: [Member], fixed: [Int64]) -> some View {
        ScrollViewReader { scroll in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack {
                    ForEach(fixed + picked, id: \.self) { id in
                        let label = members.first { $0.id == id }?.name ?? "Unavailable member"
                        let locked = fixed.contains(id)
                        let chip = HStack(spacing: 6) {
                            Text(label).lineLimit(1).truncationMode(.middle).frame(maxWidth: 160)
                            Image(systemName: locked ? "lock.fill" : "xmark").font(.caption.bold())
                        }
                        .padding(.horizontal, 12).padding(.vertical, 7)
                        .background(RipcordTheme.surface, in: Capsule())
                        .frame(minHeight: 44).contentShape(Rectangle())
                        if locked {
                            chip.accessibilityElement(children: .ignore)
                                .accessibilityLabel("\(label), included, can’t remove")
                                .accessibilityIdentifier("included-\(label)")
                        } else {
                            Button {
                                picked.removeAll { $0 == id }
                                failure = nil
                            } label: {
                                chip
                            }
                            .accessibilityLabel("Remove \(label)")
                            .accessibilityIdentifier("remove-\(label)")
                        }
                    }
                }
            }
            .onChange(of: picked) { old, new in
                if new.count > old.count, let last = new.last { scroll.scrollTo(last, anchor: .trailing) }
            }
        }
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
