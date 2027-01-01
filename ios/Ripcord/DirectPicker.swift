import SwiftUI

struct DirectRecipients {
    let original: Set<Int64>
    let selected: Set<Int64>
    let group: Bool
    let tooLong: Bool
    let valid: Bool
    let suggestName: Bool
    var full: Bool { selected.count >= 9 }

    init(state: ClientState, including: [Int64]?, picked: [Int64], name: String) {
        original = Set(including ?? []).subtracting([state.me.id])
        let selected = original.union(picked)
        self.selected = selected
        group = including != nil || selected.count > 1
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        tooLong = group && trimmed.unicodeScalars.count > 64
        valid = !tooLong && !picked.isEmpty && (!group || selected.count >= 2) && selected.count <= 9
        suggestName = group && !picked.isEmpty && trimmed.isEmpty && state.directs.contains {
            $0.kind == .groupDirect && selected.union([state.me.id]) == Set($0.memberIds)
        }
    }
}

/// Existing participants are fixed when starting a group from a conversation.
/// Only new picks can be removed, in the list or from the recipient strip.
struct DirectPicker: View {
    let session: SessionModel
    var including: [Int64]? = nil
    let open: (ChatDestination) -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var search = ""
    @FocusState private var searching: Bool
    @State private var picked: [Int64] = []
    @State private var name = ""
    @State private var submitting = false
    @State private var created: Int64?
    @State private var failure: String?

    var body: some View {
        if let state = session.state, state.supportsDirects {
            let recipients = DirectRecipients(state: state, including: including, picked: picked, name: name)
            VStack(spacing: 0) {
                MemberSearch(text: $search).focused($searching)
                results(state, original: recipients.original, full: recipients.full)
                if dynamicTypeSize.isAccessibilitySize || verticalSizeClass == .compact {
                    ScrollView { actions(state, recipients) }
                        .scrollBounceBehavior(.basedOnSize)
                        .scrollDismissesKeyboard(.interactively)
                } else {
                    actions(state, recipients)
                }
            }
            .background(RipcordTheme.palette.navigation)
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

    private func results(_ state: ClientState, original: Set<Int64>, full: Bool) -> some View {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let matches = session.directory.all.filter {
            $0.id != state.me.id && (query.isEmpty || $0.name.localizedStandardContains(query))
        }
        let locked = matches.filter { original.contains($0.id) }
        let groups = MemberGroups(matches.filter { !original.contains($0.id) })
        let available = groups.online + groups.away + groups.offline
        return List {
            if including != nil && query.isEmpty {
                Text("This starts a separate group. Previous messages stay here.")
                    .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
                    .listRowBackground(Color.clear)
            }
            if !locked.isEmpty {
                Section {
                    ForEach(locked, id: \.id) { member in
                        fixedRecipient(member, blocked: state.blockedUserIds.contains(member.id), locked: true)
                    }
                } header: {
                    Text("Already in this conversation").memberSectionStyle()
                }
            }
            if !available.isEmpty {
                Section {
                    ForEach(available, id: \.id) { member in
                        if state.blockedUserIds.contains(member.id) {
                            fixedRecipient(member, blocked: true, locked: false)
                        } else {
                            recipient(member, full: full)
                        }
                    }
                } header: {
                    if including != nil && query.isEmpty {
                        Text("Choose more people").memberSectionStyle()
                    }
                }
            } else if locked.isEmpty || query.isEmpty {
                MemberEmptyState(title: "No other members to choose from.", search: query)
            }
        }
        .id(query)
        .memberListStyle()
    }

    private func fixedRecipient(_ member: Member, blocked: Bool, locked: Bool) -> some View {
        let stacked = dynamicTypeSize.isAccessibilitySize && blocked
        let layout = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: RipcordTheme.Space.xs))
            : AnyLayout(HStackLayout(spacing: RipcordTheme.Space.sm))
        return layout {
            MemberLabel(session: session, member: member, blocked: blocked)
            if !stacked { Spacer(minLength: 0) }
            HStack(spacing: RipcordTheme.Space.sm) {
                if stacked { Spacer(minLength: 0) }
                if blocked { BlockButton(session: session, member: member, blocked: true) }
                if locked {
                    Image(systemName: "lock.fill").foregroundStyle(RipcordTheme.palette.secondary)
                        .accessibilityLabel("Included, can’t remove")
                }
            }
        }
        .buttonStyle(.borderless)
        .listRowBackground(RipcordTheme.palette.raised)
    }

    private func recipient(_ member: Member, full: Bool) -> some View {
        let checked = picked.contains(member.id)
        return Button {
            if checked { picked.removeAll { $0 == member.id } } else { picked.append(member.id) }
            searching = false
            search = ""
            failure = nil
        } label: {
            HStack(spacing: RipcordTheme.Space.sm) {
                MemberLabel(session: session, member: member, blocked: false)
                Spacer(minLength: 0)
                Image(systemName: checked ? "checkmark.circle.fill" : "circle")
                    .font(RipcordTheme.Typography.heading)
                    .foregroundStyle(checked ? RipcordTheme.palette.accent : RipcordTheme.palette.border)
            }
            .frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .listRowBackground(checked ? RipcordTheme.palette.selected : RipcordTheme.palette.raised)
        .disabled(full && !checked)
        .accessibilityLabel("\(member.name), \(member.status.label)")
        .accessibilityAddTraits(checked ? .isSelected : [])
        .accessibilityIdentifier("recipient-\(member.name)")
    }

    private func actions(_ state: ClientState, _ recipients: DirectRecipients) -> some View {
        let group = recipients.group
        let selected = recipients.selected
        let canSend = session.client?.hasPermission(permission: .sendMessages) == true
        let eligible = selected.allSatisfy { session.client?.canSendDirect(peerId: $0) == true }
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: RipcordTheme.Space.xs))
            : AnyLayout(HStackLayout(spacing: RipcordTheme.Space.sm))
        return VStack(alignment: .leading, spacing: RipcordTheme.Space.sm) {
            layout {
                if selected.isEmpty {
                    Text(group ? "Choose at least 2 people." : "Choose up to 9 people.")
                        .foregroundStyle(RipcordTheme.palette.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                } else {
                    chips(fixed: selected.subtracting(picked).sorted())
                }
                Text("\(selected.count) of 9").font(RipcordTheme.Typography.section).monospacedDigit()
                    .foregroundStyle(RipcordTheme.palette.secondary).fixedSize()
                    .accessibilityLabel("\(selected.count) of 9 recipients")
            }
            if group {
                TextField(
                    "Group name (optional)", text: $name,
                    prompt: Text("Group name (optional)").foregroundColor(RipcordTheme.palette.secondary)
                )
                .memberFieldStyle().submitLabel(.done)
                .accessibilityIdentifier("groupName")
                if recipients.suggestName && eligible {
                    Text("You already have a group with these people. A name can help tell them apart.")
                        .font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.secondary)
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
                } else if recipients.tooLong {
                    Text("Use up to 64 characters for the group name.")
                } else if let failure {
                    Text(failure)
                } else if session.showsReconnectWarning {
                    Text("Reconnecting…")
                        .accessibilityIdentifier("pickerReconnecting")
                }
            }
            .font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.danger)
            .fixedSize(horizontal: false, vertical: true)
            Button {
                start(selected.sorted())
            } label: {
                HStack {
                    Text(group ? "Start new group" : "Message")
                    if submitting || created != nil { ProgressView() }
                }
            }
            .buttonStyle(PrimaryButtonStyle())
            .disabled(!recipients.valid || !eligible || session.status != .connected)
            .accessibilityIdentifier("confirmRecipients")
        }
        .font(RipcordTheme.Typography.label)
        .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.md)
        .background(RipcordTheme.palette.navigation)
        .overlay(alignment: .top) { RipcordTheme.palette.rule.frame(height: 1) }
    }

    private func chips(fixed: [Int64]) -> some View {
        ScrollViewReader { scroll in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: RipcordTheme.Space.sm) {
                    ForEach(fixed + picked, id: \.self) { id in
                        let label = session.directory.byId[id]?.name ?? "Unavailable member"
                        let locked = fixed.contains(id)
                        let chip = HStack(spacing: RipcordTheme.Space.sm) {
                            Text(label).lineLimit(1).truncationMode(.middle).frame(maxWidth: 160)
                            Image(systemName: locked ? "lock.fill" : "xmark").font(RipcordTheme.Typography.section)
                        }
                        .foregroundStyle(locked ? RipcordTheme.palette.secondary : RipcordTheme.palette.accent)
                        .padding(.horizontal, RipcordTheme.Space.md).padding(.vertical, RipcordTheme.Space.sm)
                        .background(RipcordTheme.palette.raised, in: Capsule())
                        .frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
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
