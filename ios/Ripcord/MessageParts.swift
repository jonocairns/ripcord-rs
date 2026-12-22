import SwiftUI

/// The message and its independent attachment and reaction controls share
/// one text column. At accessibility sizes the header moves above it.
struct MessageContent<Extras: View>: View {
    let id: Int64
    let author: String
    let avatar: MemberAvatar
    let date: Date
    let text: AttributedString
    var edited = false
    var grouped = false
    var myId: Int64?
    @ViewBuilder let extras: Extras
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var avatarSize = RipcordTheme.Size.avatar

    var body: some View {
        let stacked = dynamicTypeSize.isAccessibilitySize
        let mentioned = MessageText.mentions(myId, in: text)
        HStack(alignment: .top, spacing: RipcordTheme.Space.avatarGap) {
            if !stacked && !grouped { avatar }
            VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) {
                    if !grouped {
                        if stacked {
                            HStack(spacing: RipcordTheme.Space.avatarGap) {
                                avatar
                                VStack(alignment: .leading, spacing: RipcordTheme.Space.xs) { byline }
                            }
                        } else {
                            HStack(alignment: .firstTextBaseline, spacing: RipcordTheme.Space.sm) { byline }
                        }
                    }
                    if !text.characters.isEmpty || edited {
                        Text(displayText)
                            .font(RipcordTheme.Typography.message)
                            .foregroundStyle(RipcordTheme.palette.body)
                            .lineSpacing(RipcordTheme.Space.xs)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .accessibilityElement(children: .combine)
                .accessibilityLabel(
                    "\(author), \(date.formatted(date: .omitted, time: .shortened)): \(String(text.characters))\(edited ? ", edited" : "")"
                )
                .accessibilityValue(mentioned ? "Mentions you" : "")
                .accessibilityIdentifier("message-\(id)")
                extras
            }
        }
        .padding(.leading, grouped && !stacked ? min(avatarSize, 52) + RipcordTheme.Space.avatarGap : 0)
        .padding(.horizontal, RipcordTheme.Space.messageInset)
        .padding(.vertical, mentioned ? RipcordTheme.Space.xs : 0)
        .background {
            if mentioned {
                RipcordTheme.palette.mentionRow.overlay(alignment: .leading) {
                    RipcordTheme.palette.mention.frame(width: 2)
                }
            }
        }
        .padding(.top, grouped ? RipcordTheme.Space.xs : RipcordTheme.Space.groupGap)
    }

    @ViewBuilder private var byline: some View {
        Text(author).font(RipcordTheme.Typography.author).foregroundStyle(RipcordTheme.palette.heading)
        Text(date, style: .time).font(RipcordTheme.Typography.timestamp)
            .foregroundStyle(RipcordTheme.palette.secondary)
    }

    private var displayText: AttributedString {
        guard edited else { return text }
        var mark = AttributedString(" (edited)")
        mark.swiftUI.font = RipcordTheme.Typography.timestamp
        mark.swiftUI.foregroundColor = RipcordTheme.palette.secondary
        return text + mark
    }
}

struct ReactionButton: View {
    let chip: ReactionChip
    var imageURL: URL?
    let action: () -> Void

    var body: some View {
        let p = RipcordTheme.palette
        let shape = RoundedRectangle(cornerRadius: RipcordTheme.Radius.control)
        Button(action: action) {
            HStack(spacing: RipcordTheme.Space.xs) {
                if let imageURL {
                    EmojiImage(url: imageURL, size: 18)
                } else {
                    Text(chip.text).font(RipcordTheme.Typography.message)
                }
                Text("\(chip.count)").font(RipcordTheme.Typography.section).monospacedDigit()
            }
            .foregroundStyle(chip.reacted ? p.body : p.secondary)
            .padding(.horizontal, RipcordTheme.Space.sm)
            .padding(.vertical, RipcordTheme.Space.xs)
            .background(chip.reacted ? p.reactionFill : p.raised, in: shape)
            .overlay(shape.strokeBorder(chip.reacted ? p.reactionBorder : .clear))
            .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(chip.text), \(chip.count)")
        .accessibilityAddTraits(chip.reacted ? .isSelected : [])
        .accessibilityIdentifier("reaction-\(chip.text)")
    }
}

/// Lays its views out in rows, wrapping to the next row when one is full,
/// as desktop wraps reaction chips.
struct WrappingHStack: Layout {
    var spacing: CGFloat = RipcordTheme.Space.xs

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        arrange(proposal.width ?? .infinity, subviews).size
    }

    func placeSubviews(
        in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()
    ) {
        let origins = arrange(bounds.width, subviews).origins
        for (subview, origin) in zip(subviews, origins) {
            subview.place(
                at: CGPoint(x: bounds.minX + origin.x, y: bounds.minY + origin.y),
                proposal: .unspecified)
        }
    }

    private func arrange(_ width: CGFloat, _ subviews: Subviews)
        -> (size: CGSize, origins: [CGPoint])
    {
        var origins: [CGPoint] = []
        var x: CGFloat = 0
        var y: CGFloat = 0
        var rowHeight: CGFloat = 0
        var widest: CGFloat = 0
        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0 && x + size.width > width {
                x = 0
                y += rowHeight + spacing
                rowHeight = 0
            }
            origins.append(CGPoint(x: x, y: y))
            widest = max(widest, x + size.width)
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
        }
        return (CGSize(width: widest, height: y + rowHeight), origins)
    }
}

/// A custom emoji's image.
struct EmojiImage: View {
    let url: URL?
    let size: CGFloat

    var body: some View {
        ServerImage(url: url) { phase in
            if let image = phase.image { image.resizable().scaledToFit() } else { Color.clear }
        }
        .frame(width: size, height: size)
    }
}

/// Picks a reaction: the common Unicode emoji, then the server's custom
/// emoji, as desktop offers them.
struct ReactionPicker: View {
    let emojis: [Emoji]
    let url: (FileRef) -> URL?
    let pick: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 52), spacing: RipcordTheme.Space.sm)],
                          spacing: RipcordTheme.Space.sm) {
                    ForEach(QuickReactions.all, id: \.self) { emoji in
                        choice(emoji, label: emoji) {
                            Text(emoji).font(RipcordTheme.Typography.heading)
                                .dynamicTypeSize(...DynamicTypeSize.xxLarge).scaleEffect(1.5)
                        }
                    }
                    ForEach(emojis, id: \.id) { emoji in
                        choice("<:\(emoji.name):\(emoji.id)>", label: ":\(emoji.name):") {
                            EmojiImage(url: url(emoji.file), size: 34)
                        }
                    }
                }
                .padding(RipcordTheme.Space.lg)
            }
            .background(RipcordTheme.palette.chat)
            .navigationTitle("Add Reaction")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium])
    }

    private func choice(_ emoji: String, label: String, content: () -> some View) -> some View {
        Button {
            dismiss()
            pick(emoji)
        } label: {
            content()
                .frame(width: 52, height: 52)
                .background(RipcordTheme.palette.raised, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
        .accessibilityIdentifier("pick-\(label)")
    }
}

/// An image attachment, full screen.
struct ImageViewer: View {
    let url: URL
    let client: Client
    let file: FileRef
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ZStack(alignment: .topTrailing) {
            RipcordTheme.palette.mediaBackdrop.ignoresSafeArea()
            ServerImage(url: url, attachment: (client, file)) { phase in
                if let image = phase.image {
                    image.resizable().scaledToFit()
                        .accessibilityLabel(file.originalName)
                        .accessibilityIdentifier("fullImage")
                } else if phase.error != nil {
                    Label("Couldn't load the image", systemImage: "photo")
                        .foregroundStyle(RipcordTheme.palette.mediaInk)
                } else {
                    ProgressView().tint(RipcordTheme.palette.mediaInk)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            Button {
                dismiss()
            } label: {
                Image(systemName: "xmark")
                    .font(RipcordTheme.Typography.heading).foregroundStyle(RipcordTheme.palette.mediaInk)
                    .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                    .background(RipcordTheme.palette.mediaScrim, in: Circle())
                    .contentShape(Rectangle())
            }
            .accessibilityLabel("Close")
            .accessibilityIdentifier("closeImage")
            .padding(RipcordTheme.Space.lg)
        }
    }
}
