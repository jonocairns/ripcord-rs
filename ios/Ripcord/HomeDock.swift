import SwiftUI

enum HomeTab: String {
    case channels = "Channels"
    case messages = "Messages"
    case you = "You"
}

struct HomeDock: View {
    @Binding var selection: HomeTab
    let avatar: MemberAvatar
    var reconnecting = false
    let channelUnread: Int64
    // Older servers don't have a Messages tab.
    let directUnread: Int64?
    let call: VoiceBar?

    var body: some View {
        let colors = RipcordTheme.palette
        let shape = RoundedRectangle(cornerRadius: RipcordTheme.Radius.dock, style: .continuous)
        VStack(spacing: 0) {
            if let call {
                call
                colors.controlBorder.frame(height: 1).padding(.horizontal, RipcordTheme.Space.lg)
            }
            HStack(spacing: 0) {
                tab(.channels, unread: channelUnread)
                if let directUnread { tab(.messages, unread: directUnread) }
                tab(.you, unread: 0)
            }
            .padding(RipcordTheme.Space.xs)
        }
        .background(colors.dock, in: shape)
        .overlay(shape.strokeBorder(colors.rule))
    }

    private func tab(_ item: HomeTab, unread: Int64) -> some View {
        let colors = RipcordTheme.palette
        let selected = selection == item
        let fill = selected ? colors.controlHighlight : colors.dock
        let status = reconnecting ? "Reconnecting" : "Online"
        return Button { selection = item } label: {
            VStack(spacing: RipcordTheme.Space.xs) {
                Group {
                    switch item {
                    case .channels: Image(systemName: "number")
                    case .messages: Image(systemName: selected ? "bubble.left.and.bubble.right.fill" : "bubble.left.and.bubble.right")
                    case .you:
                        avatar.overlay(alignment: .bottomTrailing) {
                            PresenceDot(color: reconnecting ? colors.away : colors.online, background: fill)
                        }
                        .dynamicTypeSize(.large).scaleEffect(0.65)
                    }
                }
                .font(RipcordTheme.Typography.heading)
                .frame(width: RipcordTheme.Space.xl, height: RipcordTheme.Space.xl)
                .overlay(alignment: .topLeading) {
                    if unread > 0 {
                        Text(unread > 99 ? "99+" : "\(unread)")
                            .font(RipcordTheme.Typography.tab).monospacedDigit()
                            .padding(.horizontal, RipcordTheme.Space.xs)
                            .frame(minWidth: 18, minHeight: 18)
                            .foregroundStyle(colors.onBadge).background(colors.badge, in: Capsule())
                            .fixedSize().offset(x: RipcordTheme.Space.xl, y: -RipcordTheme.Space.xs)
                    }
                }
                .dynamicTypeSize(...DynamicTypeSize.xLarge)
                Text(item.rawValue).font(RipcordTheme.Typography.tab).lineLimit(1).minimumScaleFactor(0.75)
            }
            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
            .foregroundStyle(selected ? colors.accent : colors.secondary)
            .frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.tab)
            .background(fill, in: Capsule()).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(item.rawValue)
        .accessibilityValue(item == .you ? status : unread > 0 ? "\(unread) unread" : "")
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("tab\(item.rawValue)")
    }
}
