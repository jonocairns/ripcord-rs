import SwiftUI

/// The call's controls, shown under every screen while in voice: which
/// channel, mute, deafen, and leave.
struct VoiceBar: View {
    let voice: VoiceModel
    let channelName: String
    let onOpen: () -> Void
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var iconSize = 19

    var body: some View {
        HStack(spacing: 8) {
            Button(action: onOpen) {
                HStack(spacing: 8) {
                    Image(systemName: "waveform")
                        .font(.system(size: min(iconSize, 24), weight: .semibold))
                        .foregroundStyle(RipcordTheme.online)
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(dynamicTypeSize.isAccessibilitySize ? "In call" : "Voice connected")
                            .font(.caption.weight(.semibold)).foregroundStyle(RipcordTheme.online)
                        if !dynamicTypeSize.isAccessibilitySize {
                            Text(channelName).font(.caption).foregroundStyle(RipcordTheme.text)
                                .lineLimit(1)
                        }
                    }
                    Spacer(minLength: 0)
                }
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Voice connected to \(channelName)")
            .accessibilityIdentifier("openVoice")

            if voice.canSpeak {
                control(
                    voice.micMuted ? "Unmute" : "Mute",
                    symbol: voice.micMuted ? "mic.slash.fill" : "mic.fill",
                    muted: voice.micMuted, value: voice.micMuted ? "Muted" : "Unmuted",
                    identifier: "toggleMicrophone"
                ) { voice.toggleMute() }
            } else {
                // Listen-only: the token has no microphone.
                Image(systemName: "mic.slash")
                    .font(.system(size: min(iconSize, 24), weight: .semibold))
                    .foregroundStyle(RipcordTheme.muted)
                    .frame(width: 44, height: 44)
                    .accessibilityLabel("Listen only")
                    .accessibilityValue(voice.publishing ? "Publishing" : "Not publishing")
                    .accessibilityIdentifier("listenOnly")
            }
            control(
                voice.deafened ? "Undeafen" : "Deafen",
                symbol: voice.deafened ? "headphones.slash" : "headphones",
                muted: voice.deafened, value: voice.deafened ? "Deafened" : "Listening",
                identifier: "toggleDeafen"
            ) { voice.toggleDeafen() }
            control(
                "Leave", symbol: "phone.down.fill", destructive: true, identifier: "leaveVoice"
            ) { Task { await voice.leave() } }
        }
        .padding(.horizontal, 16).padding(.vertical, 8)
        .background(RipcordTheme.sidebar)
        .overlay(alignment: .top) { Rectangle().fill(RipcordTheme.border).frame(height: 1) }
        .sensoryFeedback(.selection, trigger: voice.micMuted)
        .sensoryFeedback(.selection, trigger: voice.deafened)
    }

    private func control(
        _ title: String, symbol: String, muted: Bool = false, destructive: Bool = false,
        value: String = "", identifier: String, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: min(iconSize, 24), weight: .semibold))
                .foregroundStyle(
                    destructive ? RipcordTheme.onDanger : muted ? RipcordTheme.danger : RipcordTheme.text
                )
                .frame(width: 44, height: 44)
                .background(
                    destructive
                        ? RipcordTheme.danger : muted ? RipcordTheme.dangerSurface : RipcordTheme.raised,
                    in: Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(title)
        .accessibilityValue(value)
        .accessibilityIdentifier(identifier)
    }
}
