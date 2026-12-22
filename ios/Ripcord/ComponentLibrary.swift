#if DEBUG
    import SwiftUI

    /// Lives for one presentation. None of the examples need a session or a server.
    struct ComponentLibrary: View {
        @Environment(\.dismiss) private var dismiss
        @FocusState private var composing: Bool
        @State private var draft = ""
        @State private var reply = ""
        @State private var watching = true
        @State private var fire = false
        @State private var muted = true
        @State private var deafened = false
        @State private var inCall = true
        @State private var tab = HomeTab.channels
        @State private var showMembers = false
        private let avatar = MemberAvatar(name: "River", userId: 2)

        var body: some View {
            let p = RipcordTheme.palette
            NavigationStack {
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        channels
                        messages
                        controls
                    }
                }
                .scrollDismissesKeyboard(.interactively)
                .background(p.chat)
                .navigationTitle("Component library")
                .navigationBarTitleDisplayMode(.inline)
                .toolbarBackground(p.navigation, for: .navigationBar)
                .toolbarBackground(.visible, for: .navigationBar)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }
                    }
                }
            }
        }

        private var channels: some View {
            let p = RipcordTheme.palette
            return VStack(alignment: .leading, spacing: 0) {
                Text("Text Channels")
                    .font(RipcordTheme.Typography.section)
                    .foregroundStyle(p.secondary)
                    .padding(RipcordTheme.Space.sm)
                    .accessibilityAddTraits(.isHeader)
                ChannelRow(name: "General Text", kind: .text)
                    .background(p.selected, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
                    .accessibilityAddTraits(.isSelected)
                ChannelRow(name: "game-night", kind: .text, isPrivate: true)
                ChannelRow(name: "screenshots", kind: .text, unread: 2)
            }
            .padding(.horizontal, RipcordTheme.Space.lg)
            .padding(.vertical, RipcordTheme.Space.sm)
            .background(p.navigation)
        }

        @ViewBuilder private var messages: some View {
            let start = Calendar.current.date(bySettingHour: 19, minute: 38, second: 0, of: .now) ?? .now
            MessageContent(
                id: 1, author: "Ben", avatar: MemberAvatar(name: "Ben", userId: 3), date: start,
                text: "Anyone up for a game tonight?\nThinking around 8."
            ) {
                WrappingHStack {
                    ReactionButton(chip: ReactionChip(emoji: "👀", count: watching ? 2 : 1, reacted: watching)) {
                        watching.toggle()
                    }
                    ReactionButton(chip: ReactionChip(emoji: "🔥", count: fire ? 2 : 1, reacted: fire)) {
                        fire.toggle()
                    }
                }
            }
            MessageContent(
                id: 2, author: "Maya", avatar: MemberAvatar(name: "Maya", userId: 1),
                date: start.addingTimeInterval(180),
                text: MessageText.attributed("<@2> did you finish the new map?", names: [2: "River"], emojis: [:]),
                myId: 2
            ) {}
            if !reply.isEmpty {
                MessageContent(
                    id: 3, author: "River", avatar: MemberAvatar(name: "River", userId: 2),
                    date: start.addingTimeInterval(360),
                    text: MessageText.attributed(reply, names: [1: "Maya", 2: "River", 3: "Ben"], emojis: [:]),
                    myId: 2
                ) {}
            }
        }

        private var controls: some View {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.md) {
                Text("Preview a reply, react or try the mic button. Nothing is sent, recorded or saved.")
                    .font(RipcordTheme.Typography.caption)
                    .foregroundStyle(RipcordTheme.palette.secondary)
                ChatComposer(title: "#General Text", text: $draft, focused: $composing) {
                    reply = draft.trimmingCharacters(in: .whitespacesAndNewlines)
                    draft = ""
                    composing = false
                }
                Toggle("Preview a call", isOn: $inCall)
                    .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.body)
                VStack(spacing: 0) {
                    HomeHeader(tab: tab, server: "Game night", avatar: avatar, reconnecting: false, canSend: true,
                               serverMenu: { showMembers = true }, members: { showMembers = true },
                               newMessage: { composing = true })
                        .popover(isPresented: $showMembers) {
                            Text("Game night: Ben, Maya and River").padding().presentationCompactAdaptation(.popover)
                        }
                    HomeDock(selection: $tab, avatar: avatar, channelUnread: 2, directUnread: 103,
                             call: inCall ? previewCall : nil)
                        .padding(RipcordTheme.Space.md)
                        .background(RipcordTheme.palette.navigation, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
                }
                .clipShape(RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
                VStack(alignment: .leading, spacing: 0) {
                    NavigationLink { ConnectingView() } label: {
                        Label("Connecting screen", systemImage: "arrow.triangle.2.circlepath")
                            .frame(minHeight: RipcordTheme.Size.touch)
                    }
                    NavigationLink { AboutView() } label: {
                        Label("About Ripcord", systemImage: "info.circle")
                            .frame(minHeight: RipcordTheme.Size.touch)
                    }
                }
                .font(RipcordTheme.Typography.navigation).foregroundStyle(RipcordTheme.palette.accent)
                Button("Reset examples") {
                    composing = false
                    draft = ""
                    reply = ""
                    watching = true
                    fire = false
                    muted = true
                    deafened = false
                    inCall = true
                    tab = .channels
                }
                .buttonStyle(PrimaryButtonStyle())
                .disabled(draft.isEmpty && reply.isEmpty && watching && !fire && muted && !deafened && inCall && tab == .channels)
            }
            .padding(RipcordTheme.Space.lg)
        }

        private var previewCall: VoiceBar {
            VoiceBar(channelName: "General Voice", reconnecting: false, micMuted: muted || deafened, deafened: deafened,
                     onOpen: { tab = .channels },
                     toggleMute: {
                         muted = !(muted || deafened)
                         deafened = false
                     },
                     toggleDeafen: { deafened.toggle() }, leave: { inCall = false })
        }
    }
#endif
