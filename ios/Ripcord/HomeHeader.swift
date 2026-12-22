import SwiftUI

struct HomeHeader: View {
    let tab: HomeTab
    let server: String
    let avatar: MemberAvatar
    let reconnecting: Bool
    let canSend: Bool
    let serverMenu: () -> Void
    let members: () -> Void
    let newMessage: () -> Void

    var body: some View {
        let p = RipcordTheme.palette
        HStack(spacing: RipcordTheme.Space.md) {
            switch tab {
            case .channels:
                Button(action: serverMenu) {
                    HStack(spacing: RipcordTheme.Space.sm) {
                        Text(server).lineLimit(2).minimumScaleFactor(0.6).multilineTextAlignment(.leading)
                        Image(systemName: "chevron.right").font(RipcordTheme.Typography.title)
                            .foregroundStyle(p.body).accessibilityHidden(true)
                    }
                    .frame(minWidth: RipcordTheme.Size.touch, minHeight: RipcordTheme.Size.touch)
                    .contentShape(Rectangle())
                }
                .accessibilityHint("Opens server menu").accessibilityIdentifier("serverMenu")
                Spacer(minLength: 0)
                action("Members", icon: "person.2.fill", perform: members).accessibilityIdentifier("showMembers")
            case .messages:
                Text("Messages").accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
                action("New message", icon: "square.and.pencil", perform: newMessage)
                    .disabled(!canSend).accessibilityIdentifier("newMessage")
            case .you:
                avatar.overlay(alignment: .bottomTrailing) {
                    PresenceDot(color: reconnecting ? p.away : p.online, background: p.homeStart)
                }
                VStack(alignment: .leading, spacing: 0) {
                    Text(avatar.name).font(.title2.bold()).lineLimit(2).truncationMode(.middle)
                    Text(reconnecting ? "Reconnecting" : "Online")
                        .font(RipcordTheme.Typography.section).foregroundStyle(p.body)
                }
                .accessibilityElement(children: .combine).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
            }
        }
        .buttonStyle(.plain)
        .font(RipcordTheme.Typography.home).foregroundStyle(p.heading)
        .frame(minHeight: RipcordTheme.Size.touch)
        .padding(.horizontal, RipcordTheme.Space.xl).padding(.vertical, RipcordTheme.Space.md)
    }

    private func action(_ label: String, icon: String, perform: @escaping () -> Void) -> some View {
        Button(action: perform) {
            Image(systemName: icon).font(RipcordTheme.Typography.title)
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                .background(RipcordTheme.palette.headerAction, in: Circle())
        }.accessibilityLabel(label)
    }
}

struct ServerSheet: View {
    let session: SessionModel
    let members: () -> Void
    let blocked: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .body) private var iconWidth = RipcordTheme.Space.xl

    var body: some View {
        let p = RipcordTheme.palette
        let name = session.state?.server.name ?? ""
        ScrollView {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                HStack(spacing: RipcordTheme.Space.md) {
                    Text(name.prefix(1).uppercased()).font(RipcordTheme.Typography.home)
                        .foregroundStyle(p.avatarInk).accessibilityHidden(true)
                        .frame(width: RipcordTheme.Size.serverIcon, height: RipcordTheme.Size.serverIcon)
                        .background(p.avatars[4], in: RoundedRectangle(cornerRadius: RipcordTheme.Space.lg))
                    Text(name).font(.title2.bold()).foregroundStyle(p.heading).accessibilityAddTraits(.isHeader)
                }
                VStack(spacing: 0) {
                    row("Members", icon: "person.2", action: members)
                        .accessibilityIdentifier("serverMembers")
                    if session.state?.supportsDirects == true {
                        Divider().padding(.leading, RipcordTheme.Space.lg + iconWidth + RipcordTheme.Space.md)
                        row("Blocked members", icon: "person.crop.circle.badge.minus", action: blocked)
                    }
                }
                .background(p.raised, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
                row("Sign out", icon: "rectangle.portrait.and.arrow.right", role: .destructive) {
                    Task { await session.signOut() }
                }
                .background(p.raised, in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.home))
                .accessibilityIdentifier("signOut").disabled(session.busy)
            }
            .font(RipcordTheme.Typography.message.weight(.medium)).buttonStyle(.plain)
            .padding(.horizontal, RipcordTheme.Space.lg).padding(.top, RipcordTheme.Space.xl)
        }
        .presentationBackground(p.chat).presentationDragIndicator(.visible)
        .presentationDetents(typeSize.isAccessibilitySize ? [.large] : [.height(312), .large])
    }

    private func row(_ label: String, icon: String, role: ButtonRole? = nil, action: @escaping () -> Void) -> some View {
        Button(role: role, action: action) {
            HStack(spacing: RipcordTheme.Space.md) {
                Image(systemName: icon).frame(width: iconWidth).accessibilityHidden(true)
                Text(label)
                Spacer(minLength: 0)
                if role == nil {
                    Image(systemName: "chevron.right").font(RipcordTheme.Typography.section)
                        .foregroundStyle(RipcordTheme.palette.secondary).accessibilityHidden(true)
                }
            }
            .frame(minHeight: RipcordTheme.Size.touch)
            .foregroundStyle(role == .destructive ? RipcordTheme.palette.danger : RipcordTheme.palette.body)
            .padding(.horizontal, RipcordTheme.Space.lg).padding(.vertical, RipcordTheme.Space.xs)
            .contentShape(Rectangle())
        }
    }
}
