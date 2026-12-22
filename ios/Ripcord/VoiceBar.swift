import SwiftUI

/// The call's controls, shown under every screen while in voice: which
/// channel, mute, deafen, and leave.
struct VoiceBar: View {
    let voice: VoiceModel
    let channelName: String
    let onOpen: () -> Void
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let colors = RipcordTheme.palette
        let reconnecting = voice.showsReconnecting
        let ink = reconnecting ? colors.away : colors.online
        HStack(spacing: RipcordTheme.Space.sm) {
            Button(action: onOpen) {
                HStack(spacing: RipcordTheme.Space.sm) {
                    if dynamicTypeSize.isAccessibilitySize {
                        Text(reconnecting ? "Retrying" : "In call")
                            .font(RipcordTheme.Typography.section).foregroundStyle(ink)
                            .lineLimit(1).minimumScaleFactor(0.75)
                    } else {
                        Image(systemName: reconnecting ? "arrow.triangle.2.circlepath" : "waveform")
                            .font(RipcordTheme.Typography.heading)
                            .foregroundStyle(ink)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                            Text(reconnecting ? "Reconnecting" : "Voice connected")
                                .font(RipcordTheme.Typography.section).foregroundStyle(ink)
                            Text(channelName).font(RipcordTheme.Typography.caption)
                                .foregroundStyle(colors.body).lineLimit(1).truncationMode(.middle)
                        }
                    }
                    Spacer(minLength: 0)
                }
                .frame(minHeight: RipcordTheme.Size.touch)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(reconnecting ? "Reconnecting to \(channelName)" : "Voice connected to \(channelName)")
            .accessibilityIdentifier("openVoice")

            HStack(spacing: RipcordTheme.Space.sm) {
                if voice.canSpeak {
                    VoiceControl(kind: .microphone(muted: voice.micMuted)) { voice.toggleMute() }
                } else {
                    // Listen-only: the token has no microphone.
                    Image(systemName: "mic.slash")
                        .font(RipcordTheme.Typography.heading).dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .foregroundStyle(colors.silenced)
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .accessibilityLabel("Listen only")
                        .accessibilityValue(voice.publishing ? "Publishing" : "Not publishing")
                        .accessibilityIdentifier("listenOnly")
                }
                VoiceControl(kind: .headphones(deafened: voice.deafened)) { voice.toggleDeafen() }
                VoiceControl(kind: .leave) { Task { await voice.leave() } }
            }
        }
        .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.sm)
        .background(colors.navigation)
        .overlay(alignment: .top) { colors.rule.frame(height: 1) }
        .sensoryFeedback(.selection, trigger: voice.micMuted)
        .sensoryFeedback(.selection, trigger: voice.deafened)
    }
}

struct VoiceControl: View {
    enum Kind {
        case microphone(muted: Bool)
        case headphones(deafened: Bool)
        case leave
    }

    let kind: Kind
    let action: () -> Void

    var body: some View {
        let colors = RipcordTheme.palette
        switch kind {
        case .microphone(let muted):
            button(muted ? "mic.slash.fill" : "mic.fill", ink: muted ? colors.silenced : colors.body,
                   fill: muted ? colors.dangerSurface : colors.controlHighlight)
                .accessibilityLabel(muted ? "Unmute" : "Mute")
                .accessibilityValue(muted ? "Muted" : "Unmuted")
                .accessibilityIdentifier("toggleMicrophone")
        case .headphones(let deafened):
            button(deafened ? "headphones.slash" : "headphones", ink: deafened ? colors.silenced : colors.body,
                   fill: deafened ? colors.dangerSurface : colors.controlHighlight)
                .accessibilityLabel(deafened ? "Undeafen" : "Deafen")
                .accessibilityValue(deafened ? "Deafened" : "Listening")
                .accessibilityIdentifier("toggleDeafen")
        case .leave:
            button("phone.down.fill", ink: colors.onDangerFill, fill: colors.dangerFill)
                .accessibilityLabel("Leave")
                .accessibilityIdentifier("leaveVoice")
        }
    }

    private func button(_ symbol: String, ink: Color, fill: Color) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(RipcordTheme.Typography.heading).dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                .foregroundStyle(ink)
                .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                .background(fill, in: Circle())
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}
