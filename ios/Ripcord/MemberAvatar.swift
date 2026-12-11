import SwiftUI

/// A member's avatar image, over their initials on their stable `userId % 8`
/// color, which show while it loads and when they have none.
struct MemberAvatar: View {
    let name: String
    let userId: Int64
    var imageURL: URL? = nil
    var prominent = false
    @ScaledMetric(relativeTo: .body) private var size = 38
    @ScaledMetric(relativeTo: .subheadline) private var initialsSize = 15

    var body: some View {
        let side = prominent ? min(size * 1.8, 88) : min(size, 52)
        Text(name.split(separator: " ").prefix(2).map { String($0.prefix(1)) }.joined().uppercased())
            .font(
                .system(
                    size: prominent ? min(initialsSize * 1.3, 30) : min(initialsSize, 22),
                    weight: .semibold)
            )
            .foregroundStyle(.white)
            .frame(width: side, height: side)
            .background(RipcordTheme.avatarColor(for: userId), in: Circle())
            .overlay {
                if let imageURL {
                    AsyncImage(url: imageURL) { image in
                        image.resizable().scaledToFill()
                    } placeholder: {
                        Color.clear
                    }
                    .frame(width: side, height: side)
                    .clipShape(Circle())
                }
            }
            .accessibilityHidden(true)
    }
}
