import SwiftUI

/// Resolve the room and participant again as access and the roster change.
struct VoiceRoomSheet: View {
    let session: SessionModel
    let voice: VoiceModel
    let channelId: Int64
    @State var participant: Int64?
    let openCall: () -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var size
    @Environment(\.verticalSizeClass) private var height
    private let p = RipcordTheme.palette

    var body: some View {
        let joining = voice.joiningChannel == channelId
        let seats = session.state?.voice.filter { $0.channelId == channelId } ?? []
        let selected = seats.first { $0.userId == participant }
        VStack(spacing: RipcordTheme.Space.md) {
            if let channel = session.state?.channels.first(where: { $0.id == channelId }) {
                HStack(spacing: RipcordTheme.Space.sm) {
                    if selected == nil {
                        Image(systemName: "speaker.wave.2").foregroundStyle(p.accent).accessibilityHidden(true)
                    }
                    Text(selected == nil ? channel.name : "Profile").font(RipcordTheme.Typography.heading)
                        .foregroundStyle(p.heading).lineLimit(2).accessibilityAddTraits(.isHeader)
                    Spacer(minLength: 0)
                    Button {
                        if joining { Task { await voice.leave() } }
                        dismiss()
                    } label: {
                        Image(systemName: "xmark").frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                            .contentShape(Rectangle())
                    }
                    .accessibilityLabel(joining ? "Cancel join" : "Close")
                }
                .padding(.leading, RipcordTheme.Space.lg).padding(.trailing, RipcordTheme.Space.xs)
                if let selected {
                    ScrollView { profile(session.voiceFace(selected), channel: channel) }
                } else {
                    let scrollControls = size.isAccessibilitySize || height == .compact
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            if seats.isEmpty {
                                Text("No one here yet.").font(RipcordTheme.Typography.label)
                                    .padding(.vertical, RipcordTheme.Space.md)
                            }
                            ForEach(seats, id: \.userId) { seat in
                                Button { participant = seat.userId } label: {
                                    VoiceRosterRow(face: session.voiceFace(seat))
                                }
                                .buttonStyle(.plain).disabled(joining)
                            }
                        }
                        .padding(.horizontal, RipcordTheme.Space.lg)
                        if scrollControls { footer(channel) }
                    }
                    if !scrollControls { footer(channel) }
                }
            }
        }
        .padding(.top, RipcordTheme.Space.md).foregroundStyle(p.secondary)
        .presentationBackground(p.chat).presentationDragIndicator(.visible)
        .presentationDetents(size.isAccessibilitySize ? [.large] : [.medium, .large])
        .interactiveDismissDisabled(joining)
        .onChange(of: voice.channelId) { _, current in
            if current == channelId { dismiss() }
        }
    }

    private func profile(_ face: VoiceFace, channel: Channel) -> some View {
        let status = ["In \(channel.name)"] + (face.audio == .speaking ? ["Speaking"] : []) + face.indicators
        return VStack(spacing: RipcordTheme.Space.lg) {
            HStack(spacing: RipcordTheme.Space.md) {
                MemberAvatar(name: face.name, userId: face.id, imageURL: face.imageURL, diameter: RipcordTheme.Size.tab)
                VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                    Text(session.directory.directNames[face.id] ?? face.name)
                        .font(RipcordTheme.Typography.title).foregroundStyle(p.heading)
                    Text(status.joined(separator: " · ")).font(RipcordTheme.Typography.caption)
                }
                Spacer(minLength: 0)
            }
            if !face.mine, voice.channelId == channelId {
                Button { voice.toggleMuteForMe(face.id) } label: {
                    Label(face.mutedForMe ? "Unmute for me" : "Mute for me", systemImage: "speaker.slash.fill")
                        .font(RipcordTheme.Typography.label)
                        .foregroundStyle(face.mutedForMe ? p.silenced : p.body)
                        .frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch)
                        .background(p.raised, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
                }
                .buttonStyle(.plain).sensoryFeedback(.selection, trigger: face.mutedForMe)
                .accessibilityHint("Only changes how you hear their microphone")
            }
            Button("View \(channel.name)") { participant = nil }.buttonStyle(PrimaryButtonStyle())
        }
        .padding(.horizontal, RipcordTheme.Space.lg)
    }

    private func footer(_ channel: Channel) -> some View {
        VStack(spacing: RipcordTheme.Space.md) {
            if let error = voice.errorMessage {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(RipcordTheme.Typography.label).foregroundStyle(p.danger)
                    .accessibilityIdentifier("voiceError")
            }
            if voice.channelId == channelId {
                Button("Open call", action: openCall).buttonStyle(PrimaryButtonStyle())
                Button("Leave voice", role: .destructive) {
                    Task { await voice.leave() }
                    dismiss()
                }
                .font(RipcordTheme.Typography.label).foregroundStyle(p.danger)
                .frame(minHeight: RipcordTheme.Size.touch)
            } else {
                VoiceJoinControls(session: session, voice: voice, channel: channel)
            }
        }
        .padding(RipcordTheme.Space.lg).overlay(alignment: .top) { p.rule.frame(height: 1) }
    }
}

/// Used by the sheet and by a pushed invitation (notification or rejoin).
struct VoiceJoinControls: View {
    let session: SessionModel
    let voice: VoiceModel
    let channel: Channel
    @State private var muted = true
    @Environment(\.dynamicTypeSize) private var size
    private let p = RipcordTheme.palette

    var body: some View {
        let canSpeak = !channel.private || session.state?.channelPermissions.contains {
            $0.channelId == channel.id && $0.permissions.contains(.speak)
        } == true
        let joining = voice.joiningChannel == channel.id
        VStack(spacing: RipcordTheme.Space.md) {
            if canSpeak {
                let layout = size.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: RipcordTheme.Space.xs))
                    : AnyLayout(HStackLayout(spacing: RipcordTheme.Space.xs))
                layout {
                    micChoice(true)
                    micChoice(false)
                }
                .padding(RipcordTheme.Space.xs)
                .background(p.navigation, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
                .accessibilityElement(children: .contain).accessibilityLabel("Microphone when joining")
            } else {
                Label("Listen only", systemImage: "headphones").font(RipcordTheme.Typography.label)
                    .foregroundStyle(p.secondary)
            }
            Button {
                let startMuted = muted || !canSpeak
                Task {
                    guard session.status == .connected, session.can(.joinVoiceChannels, in: channel.id) else { return }
                    await voice.join(channel.id, muted: startMuted)
                }
            } label: {
                HStack(spacing: RipcordTheme.Space.sm) {
                    if joining { ProgressView() }
                    Text(joining ? "Joining…" : voice.channelId == nil ? "Join \(channel.name)" : "Switch to \(channel.name)")
                        .multilineTextAlignment(.center)
                }
            }
            .buttonStyle(PrimaryButtonStyle())
            .disabled(session.status != .connected || !session.can(.joinVoiceChannels, in: channel.id))
            .accessibilityIdentifier("joinVoice")
        }
        .disabled(voice.joiningChannel != nil)
        .onChange(of: canSpeak) { _, allowed in if !allowed { muted = true } }
    }

    private func micChoice(_ off: Bool) -> some View {
        let selected = muted == off
        return Button { muted = off } label: {
            Label(off ? "Muted" : "Mic on", systemImage: off ? "mic.slash.fill" : "mic.fill")
                .font(RipcordTheme.Typography.label).foregroundStyle(selected ? p.accent : p.secondary)
                .frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch)
                .background(selected ? p.chat : p.navigation, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.control))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain).accessibilityAddTraits(selected ? .isSelected : [])
    }
}
