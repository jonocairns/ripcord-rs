import SwiftUI

struct VoiceFace: Identifiable {
    enum Audio { case quiet, speaking, muted, deafened, listenOnly }

    let id: Int64
    let name: String
    var imageURL: URL?
    var mine = false
    var audio: Audio = .quiet
    var sharingAs: String?

    var title: String { mine ? "\(name) (you)" : sharingAs ?? name }

    var label: String {
        var parts = [title]
        switch audio {
        case .muted: parts.append("Muted")
        case .deafened: parts.append("Deafened")
        case .listenOnly: parts.append("Listen only")
        case .quiet, .speaking: break
        }
        if sharingAs != nil { parts.append("Sharing screen") }
        return parts.joined(separator: ", ")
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
                            case .deafened: badge("speaker.slash.fill", p.silenced, p.dangerSurface, diameter)
                            case .listenOnly: badge("headphones", p.secondary, p.controlHighlight, diameter)
                            case .quiet: EmptyView()
                            }
                        }
                        .overlay(alignment: .topTrailing) {
                            if face.sharingAs != nil { badge("rectangle.on.rectangle", p.liveScreen, p.controlHighlight, diameter) }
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
