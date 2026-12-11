import SwiftUI

/// Lays its views out in rows, wrapping to the next row when one is full,
/// as desktop wraps reaction chips.
struct WrappingHStack: Layout {
    var spacing: CGFloat = 6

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
        AsyncImage(url: url) { image in
            image.resizable().scaledToFit()
        } placeholder: {
            Color.clear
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
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 52), spacing: 8)], spacing: 8) {
                    ForEach(QuickReactions.all, id: \.self) { emoji in
                        choice(emoji, label: emoji) {
                            Text(emoji).font(.largeTitle)
                        }
                    }
                    ForEach(emojis, id: \.id) { emoji in
                        choice("<:\(emoji.name):\(emoji.id)>", label: ":\(emoji.name):") {
                            EmojiImage(url: url(emoji.file), size: 34)
                        }
                    }
                }
                .padding()
            }
            .background(RipcordTheme.background)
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
                .background(RipcordTheme.raised, in: RoundedRectangle(cornerRadius: 12))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
        .accessibilityIdentifier("pick-\(label)")
    }
}

/// An image attachment, full screen.
struct ImageViewer: View {
    let url: URL
    let name: String
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ZStack(alignment: .topTrailing) {
            Color.black.ignoresSafeArea()
            AsyncImage(url: url) { phase in
                if let image = phase.image {
                    image.resizable().scaledToFit()
                        .accessibilityLabel(name)
                        .accessibilityIdentifier("fullImage")
                } else if phase.error != nil {
                    Label("Couldn't load the image", systemImage: "photo")
                        .foregroundStyle(.white)
                } else {
                    ProgressView().tint(.white)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            Button {
                dismiss()
            } label: {
                Image(systemName: "xmark")
                    .font(.title3.weight(.semibold)).foregroundStyle(.white)
                    .frame(width: 44, height: 44)
                    .background(.black.opacity(0.6), in: Circle())
            }
            .accessibilityLabel("Close")
            .accessibilityIdentifier("closeImage")
            .padding()
        }
    }
}
