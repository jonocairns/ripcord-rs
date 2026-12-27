import SwiftUI

struct NotificationSettingsView: View {
    let session: SessionModel
    @EnvironmentObject private var notifications: PushNotifications
    @Environment(\.openURL) private var openURL
    private let p = RipcordTheme.palette

    var body: some View {
        List {
            if session.status != .connected {
                Text("Reconnect to change notifications.").listRowBackground(p.raised)
            } else if let settings = notifications.settings {
                if !settings.enabled {
                    Text("This server hasn’t set up push notifications.").listRowBackground(p.raised)
                } else if notifications.denied {
                    SettingsSection(title: "Notifications off") {
                        Text(settings.preferences == nil
                             ? "Allow notifications in iOS Settings, then turn them on here."
                             : "Allow notifications in iOS Settings to resume alerts with your saved choices.")
                        Button("Open iOS Settings") {
                            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                        }
                        .foregroundStyle(p.accent)
                    }
                } else if let preferences = settings.preferences, !notifications.needsPermission {
                    choices(settings, preferences)
                        .disabled(notifications.working)
                } else {
                    SettingsSection(title: "On this device") {
                        Text(settings.preferences == nil
                             ? "Get direct and group messages and direct @mentions. You can change these settings and add voice alerts after you turn notifications on."
                             : "Allow notifications to resume alerts with your saved choices.")
                        Button("Enable notifications") {
                            notifications.update(session) {
                                $0 = $0 ?? PushPreferences(directMessages: true, defaultText: .mentions,
                                                          textOverrides: [], voiceChannelIds: [])
                            }
                        }
                        .foregroundStyle(p.accent)
                        .disabled(notifications.working || notifications.failure != nil)
                    }
                }
                if settings.preferences != nil {
                    Button(notifications.denied ? "Clear saved notification choices" : "Turn off notifications", role: .destructive) {
                        notifications.update(session) { $0 = nil }
                    }
                    .foregroundStyle(p.danger).listRowBackground(p.raised)
                    .disabled(notifications.working)
                }
            }
            if notifications.working { ProgressView("Checking notifications…").listRowBackground(p.raised) }
            if let failure = notifications.failure {
                SettingsSection(title: "Notifications unavailable") {
                    Text(failure).foregroundStyle(p.danger)
                    Button("Try again") { notifications.reload(session) }.foregroundStyle(p.accent)
                }
            }
        }
        .font(RipcordTheme.Typography.navigation)
        .foregroundStyle(p.body)
        .scrollContentBackground(.hidden)
        .background(p.navigation)
        .navigationTitle("Notifications")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { if !notifications.working { notifications.reload(session) } }
    }

    @ViewBuilder private func choices(_ settings: PushSettings, _ preferences: PushPreferences) -> some View {
        let channels = session.state?.channels ?? []
        SettingsSection(title: "On this device") {
            Toggle("Direct and group messages", isOn: Binding(
                get: { preferences.directMessages },
                set: { enabled in notifications.update(session) { $0?.directMessages = enabled } }))
                .accessibilityIdentifier("directAlerts")
            modeMenu("Text channel default", mode: preferences.defaultText) { mode in
                if let mode { notifications.update(session) { $0?.defaultText = mode } }
            }
        }
        SettingsSection(title: "Text channels") {
            ForEach(channels.filter { $0.kind == .text && settings.eligibleTextChannelIds.contains($0.id) }, id: \.id) { channel in
                let mode = preferences.textOverrides.first { $0.channelId == channel.id }?.mode
                modeMenu(channel.name, mode: mode, canInherit: true) { mode in
                    notifications.update(session) { selection in
                        selection?.textOverrides.removeAll { $0.channelId == channel.id }
                        if let mode { selection?.textOverrides.append(TextAlertOverride(channelId: channel.id, mode: mode)) }
                    }
                }
            }
        }
        let voice = channels.filter {
            $0.kind == .voice && settings.eligibleVoiceChannelIds.contains($0.id) && session.can(.joinVoiceChannels, in: $0.id)
        }
        SettingsSection(title: "Voice channels") {
            Text(voice.isEmpty ? "There are no voice channels you can join."
                : "Get an alert when someone starts a call. Tapping it opens the channel without joining.")
                .font(RipcordTheme.Typography.caption).foregroundStyle(p.secondary)
            ForEach(voice, id: \.id) { channel in
                let on = preferences.voiceChannelIds.contains(channel.id)
                Button {
                    notifications.update(session) { selection in
                        if on { selection?.voiceChannelIds.removeAll { $0 == channel.id } }
                        else { selection?.voiceChannelIds.append(channel.id) }
                    }
                } label: {
                    HStack {
                        Text(channel.name)
                        Spacer()
                        Image(systemName: on ? "checkmark.circle.fill" : "circle")
                            .foregroundStyle(on ? p.accent : p.secondary).accessibilityHidden(true)
                    }
                    .frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityValue(on ? "Alerts on" : "Alerts off")
                .accessibilityIdentifier("voiceAlert-\(channel.name)")
            }
        }
    }

    private func modeMenu(_ title: String, mode: TextAlertMode?, canInherit: Bool = false,
                          change: @escaping @MainActor @Sendable (TextAlertMode?) -> Void) -> some View {
        Menu {
            Picker(title, selection: Binding(get: { mode }, set: change)) {
                if canInherit { Text("Use default").tag(TextAlertMode?.none) }
                ForEach([TextAlertMode.all, .mentions, .off], id: \.self) { option in
                    Text(option.label).tag(Optional(option))
                }
            }
        } label: {
            let value = HStack(spacing: RipcordTheme.Space.xs) {
                Text(mode?.label ?? "Default")
                Image(systemName: "chevron.up.chevron.down").font(RipcordTheme.Typography.caption)
            }
            .foregroundStyle(mode == nil ? p.secondary : p.accent)
            ViewThatFits(in: .horizontal) {
                HStack {
                    Text(title).fixedSize()
                    Spacer()
                    value.fixedSize()
                }
                VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                    Text(title).multilineTextAlignment(.leading)
                    value
                }
            }
            .frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch, alignment: .leading)
            .contentShape(Rectangle())
        }
        .accessibilityLabel(title)
        .accessibilityValue(mode?.label ?? "Default")
        .accessibilityIdentifier("textAlert-\(title)")
    }
}

private extension TextAlertMode {
    var label: String {
        switch self {
        case .all: "All messages"
        case .mentions: "Mentions only"
        case .off: "Off"
        }
    }
}
