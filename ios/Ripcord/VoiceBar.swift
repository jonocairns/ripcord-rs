import SwiftUI

/// The call's controls, shown under every screen while in voice.
struct VoiceBar: View {
    let channelName: String
    let reconnecting: Bool
    let micMuted: Bool
    let deafened: Bool
    let speakerOn: Bool?
    var publishing = false
    var stopCamera: (() -> Void)?
    var broadcast: ScreenBroadcastBar?
    let onOpen: () -> Void
    let toggleSpeaker: () -> Void
    let toggleMute: (() -> Void)?
    let toggleDeafen: () -> Void
    let leave: () -> Void
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let colors = RipcordTheme.palette
        let ink = reconnecting ? colors.away : colors.online
        let symbol = Image(systemName: reconnecting ? "arrow.triangle.2.circlepath" : "waveform")
            .font(RipcordTheme.Typography.heading).foregroundStyle(ink)
        broadcast
        HStack(spacing: RipcordTheme.Space.sm) {
            Button(action: onOpen) {
                ViewThatFits(in: .horizontal) {
                    if !dynamicTypeSize.isAccessibilitySize {
                        HStack(spacing: RipcordTheme.Space.sm) {
                            symbol
                            status(ink)
                        }
                        status(ink)
                    }
                    Text(reconnecting ? "Retrying" : "In call")
                        .font(RipcordTheme.Typography.section).foregroundStyle(ink)
                    symbol.dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                }
                .frame(
                    minWidth: RipcordTheme.Size.touch, maxWidth: .infinity, minHeight: RipcordTheme.Size.touch,
                    alignment: .leading
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(reconnecting ? "Reconnecting to \(channelName)" : "Voice connected to \(channelName)")
            .accessibilityIdentifier("openVoice")

            HStack(spacing: stopCamera != nil && speakerOn != nil ? RipcordTheme.Space.xs : RipcordTheme.Space.sm) {
                if let stopCamera {
                    VoiceControl(kind: .camera, action: stopCamera)
                }
                if let speakerOn {
                    VoiceControl(kind: .speaker(on: speakerOn), action: toggleSpeaker)
                }
                if let toggleMute {
                    VoiceControl(kind: .microphone(muted: micMuted), action: toggleMute)
                } else {
                    // Listen-only: the token has no microphone.
                    Image(systemName: "mic.slash")
                        .font(RipcordTheme.Typography.heading).dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .foregroundStyle(colors.silenced)
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .accessibilityLabel("Listen only")
                        .accessibilityValue(publishing ? "Publishing" : "Not publishing")
                        .accessibilityIdentifier("listenOnly")
                }
                VoiceControl(kind: .headphones(deafened: deafened), action: toggleDeafen)
                VoiceControl(kind: .leave, action: leave)
            }
        }
        .padding(.leading, RipcordTheme.Space.lg).padding(.trailing, RipcordTheme.Space.md)
        .padding(.vertical, RipcordTheme.Space.sm)
        .sensoryFeedback(.selection, trigger: micMuted)
        .sensoryFeedback(.selection, trigger: deafened)
    }

    private func status(_ ink: Color) -> some View {
        let mic = toggleMute == nil ? "Listen only" : micMuted ? "Muted" : "Mic on"
        return VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
            Text(channelName).font(RipcordTheme.Typography.section).foregroundStyle(ink)
                .lineLimit(1).truncationMode(.middle)
            Text(reconnecting ? "Reconnecting" : deafened ? "Deafened" : mic)
                .font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.body)
        }
    }
}

struct ScreenBroadcastBar: View {
    let live: Bool
    let stop: () -> Void

    var body: some View {
        let colors = RipcordTheme.palette
        Button(action: stop) {
            HStack(spacing: RipcordTheme.Space.sm) {
                Label(live ? "Screen live" : "Starting share…", systemImage: "rectangle.on.rectangle")
                Spacer(minLength: 0)
                Label("Stop", systemImage: "stop.fill")
            }
            .font(RipcordTheme.Typography.title)
            .padding(.horizontal, RipcordTheme.Space.lg)
            .frame(minHeight: RipcordTheme.Size.touch)
            .foregroundStyle(colors.liveScreen).background(colors.liveBadge)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(live ? "Screen live. Stop sharing" : "Starting screen share. Stop sharing")
        .accessibilityIdentifier("stopScreen")
    }
}

struct VoiceControl: View {
    enum Kind {
        case camera
        case speaker(on: Bool)
        case microphone(muted: Bool)
        case headphones(deafened: Bool)
        case leave
    }

    let kind: Kind
    let action: () -> Void

    var body: some View {
        let colors = RipcordTheme.palette
        switch kind {
        case .camera:
            button("video.fill", ink: colors.liveScreen, fill: colors.liveBadge)
                .accessibilityLabel("Stop sharing camera")
                .accessibilityIdentifier("stopCamera")
        case .speaker(let on):
            button(
                on ? "speaker.wave.2.fill" : "phone.fill", ink: on ? colors.onAccent : colors.body,
                fill: on ? colors.accent : colors.controlHighlight
            )
            .accessibilityLabel(on ? "Switch to earpiece" : "Switch to speaker")
            .accessibilityValue(on ? "Speaker" : "Earpiece")
            .accessibilityIdentifier("toggleSpeaker")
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
