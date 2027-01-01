import SwiftUI

struct VoiceFace: Identifiable {
    enum Audio { case quiet, speaking, muted, deafened, listenOnly }

    let id: Int64
    let name: String
    var imageURL: URL?
    var mine = false
    var audio: Audio = .quiet
    var sharingAs: String?
    var cameraOn = false
    var mutedForMe = false

    var title: String { mine ? "\(name) (you)" : sharingAs ?? name }

    var indicators: [String] {
        var parts: [String] = []
        switch audio {
        case .muted: parts.append("Muted")
        case .deafened: parts.append("Deafened")
        case .listenOnly: parts.append("Listen only")
        case .quiet, .speaking: break
        }
        if mutedForMe { parts.append("Muted for you") }
        if cameraOn { parts.append("Camera on") }
        if sharingAs != nil { parts.append("Sharing screen") }
        return parts
    }

    var label: String { ([title] + indicators).joined(separator: ", ") }
}

extension SessionModel {
    /// Only the active room has local media. Elsewhere the server's seat
    /// is authoritative. Local controls update before their seat echo.
    func voiceFace(_ member: VoiceMember) -> VoiceFace {
        let id = member.userId
        let call = voice?.channelId == member.channelId ? voice : nil
        let mine = id == state?.me.id
        let local = mine ? call : nil
        let audio: VoiceFace.Audio
        if local?.deafened ?? member.state.soundMuted { audio = .deafened }
        else if local?.canSpeak == false { audio = .listenOnly }
        else if local?.micMuted ?? member.state.micMuted { audio = .muted }
        else if call?.speaking.contains(id) == true { audio = .speaking }
        else { audio = .quiet }
        let name = directory.profileNames[id] ?? "User \(id)"
        let sharing = local.map { $0.screen.phase == .live }
            ?? call?.videos.contains(.init(userId: id, feed: .screen)) ?? member.state.sharingScreen
        let cameraOn = local.map { $0.camera.preview != nil }
            ?? call?.videos.contains(.init(userId: id, feed: .camera)) ?? member.state.webcamEnabled
        return VoiceFace(id: id, name: name, imageURL: directory.byId[id]?.avatar.flatMap(url(of:)),
                         mine: mine, audio: audio, sharingAs: sharing ? (call.map { shareName(of: id, voice: $0) } ?? name) : nil,
                         cameraOn: cameraOn, mutedForMe: voice?.mutedForMe.contains(id) == true)
    }

    func shareName(of userId: Int64, voice: VoiceModel) -> String {
        let name = directory.profileNames[userId] ?? "User \(userId)"
        guard voice.videos.contains(where: {
            $0.userId != userId && directory.profileNames[$0.userId]?.localizedLowercase == name.localizedLowercase
        }) else { return name }
        return directory.directNames[userId] ?? name
    }
}

struct VoiceRosterRow: View {
    let face: VoiceFace
    @Environment(\.dynamicTypeSize) private var size

    var body: some View {
        let p = RipcordTheme.palette
        let speaking = face.audio == .speaking
        let layout = size.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: RipcordTheme.Space.xs))
            : AnyLayout(HStackLayout(spacing: RipcordTheme.Space.sm))
        HStack(spacing: RipcordTheme.Space.md) {
            MemberAvatar(name: face.name, userId: face.id, imageURL: face.imageURL, diameter: RipcordTheme.Size.seatAvatar)
                .overlay {
                    if speaking { Circle().stroke(p.speaking, lineWidth: 2).padding(-3) }
                }
            layout {
                Text(face.name).font(RipcordTheme.Typography.label).bold(speaking)
                    .foregroundStyle(speaking ? p.heading : p.secondary)
                    .lineLimit(size.isAccessibilitySize ? nil : 1).multilineTextAlignment(.leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
                HStack(spacing: RipcordTheme.Space.sm) {
                    switch face.audio {
                    case .deafened: Image(systemName: "headphones.slash")
                    case .muted: Image(systemName: "mic.slash.fill")
                    case .listenOnly: Image(systemName: "headphones").foregroundStyle(p.secondary)
                    case .quiet, .speaking: EmptyView()
                    }
                    if face.mutedForMe { Image(systemName: "speaker.slash.fill") }
                    if face.cameraOn { Image(systemName: "video").foregroundStyle(p.liveScreen) }
                    if face.sharingAs != nil { Image(systemName: "display").foregroundStyle(p.liveScreen) }
                }
                .font(RipcordTheme.Typography.message).foregroundStyle(p.silenced)
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge).fixedSize()
            }
        }
        .padding(.vertical, RipcordTheme.Space.xs).frame(minHeight: RipcordTheme.Size.touch)
        .contentShape(Rectangle()).accessibilityElement(children: .ignore)
        .accessibilityLabel(face.label).accessibilityValue(speaking ? "Speaking" : "")
    }
}

struct VoiceFaces: View {
    let faces: [VoiceFace]
    let width: CGFloat
    var watching = false
    @Environment(\.dynamicTypeSize) private var textSize
    private let p = RipcordTheme.palette

    var body: some View {
        let pair = !watching && faces.count <= 2
        let columns = textSize.isAccessibilitySize ? 1 : min(max(1, faces.count), watching ? 3 : 2)
        let compact = width < 350 && faces.count > 4
        let target: CGFloat = watching ? (compact ? 72 : 80) : pair ? 136 : compact ? 88 : 112
        let diameter = min(target, max(64, width / CGFloat(columns) - RipcordTheme.Space.xl))
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 0, alignment: .top), count: columns),
                  spacing: compact ? RipcordTheme.Space.lg : watching ? 40 : RipcordTheme.Space.xl) {
            ForEach(faces) { face in
                VStack(spacing: RipcordTheme.Space.xs) {
                    MemberAvatar(name: face.name, userId: face.id, imageURL: face.imageURL, diameter: diameter)
                        .padding(7)
                        .overlay {
                            if face.audio == .speaking { Circle().strokeBorder(p.speaking, lineWidth: 4) }
                        }
                        .overlay(alignment: .bottomTrailing) {
                            switch face.audio {
                            case .speaking: badge("waveform", p.chat, p.speaking, diameter)
                            case .muted: badge("mic.slash.fill", p.silenced, p.dangerSurface, diameter)
                            case .deafened: badge("headphones.slash", p.silenced, p.dangerSurface, diameter)
                            case .listenOnly: badge("headphones", p.secondary, p.controlHighlight, diameter)
                            case .quiet: EmptyView()
                            }
                        }
                        .overlay(alignment: .topTrailing) {
                            if face.sharingAs != nil { badge("display", p.liveScreen, p.controlHighlight, diameter) }
                        }
                        .overlay(alignment: .topLeading) {
                            if face.cameraOn { badge("video", p.liveScreen, p.controlHighlight, diameter) }
                        }
                        .overlay(alignment: .bottomLeading) {
                            if face.mutedForMe { badge("speaker.slash.fill", p.silenced, p.dangerSurface, diameter) }
                        }
                    Text(face.title)
                        .font(pair ? RipcordTheme.Typography.heading : RipcordTheme.Typography.title)
                        .foregroundStyle(p.heading)
                        .padding(.top, RipcordTheme.Space.xs)
                    if face.audio == .listenOnly {
                        Text("Listen only").font(RipcordTheme.Typography.label).foregroundStyle(p.secondary)
                    }
                }
                .padding(.horizontal, RipcordTheme.Space.xs)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                // Keep the focus frame stable when the speaking ring disappears.
                .contentShape(.accessibility, Rectangle())
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(face.label)
                .accessibilityValue(face.audio == .speaking ? "Speaking" : "Not speaking")
                .accessibilityIdentifier("voiceMember-\(face.name)")
            }
        }
    }

    private func badge(_ symbol: String, _ ink: Color, _ fill: Color, _ diameter: CGFloat) -> some View {
        let side = max(28, diameter * 0.29)
        return Image(systemName: symbol)
            .font(.system(size: side / 2, weight: .semibold))
            .foregroundStyle(ink)
            .frame(width: side, height: side)
            .background(fill, in: Circle())
            .padding(3)
            .background(p.chat, in: Circle())
    }
}

struct WatchLive: View {
    let name: String
    let camera: Bool
    let watch: () -> Void

    var body: some View {
        Button(action: watch) {
            ViewThatFits(in: .horizontal) {
                HStack {
                    sharing.fixedSize()
                    Spacer()
                    action.fixedSize()
                }
                VStack(alignment: .leading) { sharing; action }
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .foregroundStyle(RipcordTheme.palette.liveScreen)
            .padding(.vertical, RipcordTheme.Space.md)
            .padding(.horizontal, RipcordTheme.Space.lg)
            .frame(minHeight: RipcordTheme.Size.touch)
            .background(RipcordTheme.palette.liveBadge, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(camera ? "Watch \(name)’s camera" : "Watch \(name)’s screen")
        .accessibilityIdentifier(camera ? "watchCamera-\(name)" : "watch-\(name)")
    }

    private var sharing: some View {
        Label(camera ? "\(name)’s camera" : "\(name)’s screen", systemImage: camera ? "video" : "rectangle.on.rectangle")
            .font(RipcordTheme.Typography.label)
    }

    private var action: some View { Text("Watch live").font(RipcordTheme.Typography.section) }
}
