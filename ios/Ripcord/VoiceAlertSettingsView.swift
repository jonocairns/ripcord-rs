import SwiftUI

struct VoiceAlertSettingsView: View {
    let session: SessionModel
    @EnvironmentObject private var notifications: VoiceNotifications
    @Environment(\.openURL) private var openURL

    var body: some View {
        let p = RipcordTheme.palette
        List {
            if session.status != .connected {
                Text("Reconnect to change voice alerts.")
            } else if let settings = notifications.settings {
                if !settings.enabled {
                    Text("This server hasn’t set up push notifications.")
                } else if notifications.denied {
                    SettingsSection(title: "Notifications off") {
                        Text("Allow notifications in iOS Settings, then choose a voice channel.")
                        Button("Open iOS Settings") {
                            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                        }
                    }
                } else {
                    channels(settings)
                }
                if !settings.channelIds.isEmpty {
                    Button("Turn off all voice alerts", role: .destructive) {
                        notifications.update(session, selection: [])
                    }
                    .foregroundStyle(p.danger).listRowBackground(p.raised)
                    .disabled(notifications.working)
                }
            }
            if notifications.working { ProgressView("Checking voice alerts…").listRowBackground(p.raised) }
            if let failure = notifications.failure {
                SettingsSection(title: "Voice alerts unavailable") {
                    Text(failure).foregroundStyle(p.danger)
                    Button("Try again") { notifications.reload(session) }
                }
            }
        }
        .font(RipcordTheme.Typography.navigation)
        .foregroundStyle(p.body)
        .scrollContentBackground(.hidden)
        .background(p.navigation)
        .navigationTitle("Voice alerts")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { if !notifications.working { notifications.reload(session) } }
    }

    private func channels(_ settings: VoiceAlertSettings) -> some View {
        let allowed = session.state?.channels.filter {
            $0.kind == .voice && settings.eligibleChannelIds.contains($0.id) && session.can(.joinVoiceChannels, in: $0.id)
        } ?? []
        let selected = Set(settings.channelIds).intersection(allowed.map(\.id))
        return SettingsSection(title: "On this device") {
            Text("Get an alert when someone starts a call. Tapping it opens the channel without joining.")
                .font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.secondary)
            if allowed.isEmpty { Text("There are no voice channels you can join.") }
            ForEach(allowed, id: \.id) { channel in
                let on = selected.contains(channel.id)
                Button {
                    notifications.update(session, selection: selected.symmetricDifference([channel.id]))
                } label: {
                    HStack {
                        Text(channel.name)
                        Spacer()
                        Image(systemName: on ? "checkmark.circle.fill" : "circle")
                            .foregroundStyle(on ? RipcordTheme.palette.accent : RipcordTheme.palette.secondary)
                            .accessibilityHidden(true)
                    }
                    .frame(minHeight: RipcordTheme.Size.touch).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityValue(on ? "Alerts on" : "Alerts off")
                .accessibilityIdentifier("voiceAlert-\(channel.name)")
                .disabled(notifications.working)
            }
        }
    }
}
