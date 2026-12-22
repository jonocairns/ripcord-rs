import SwiftUI

struct CredentialField<Content: View>: View {
    let title: String
    var focused = false
    @ViewBuilder let content: Content

    var body: some View {
        let outline = RoundedRectangle(cornerRadius: RipcordTheme.Radius.control)
        VStack(alignment: .leading, spacing: RipcordTheme.Space.sm) {
            Text(title)
                .font(RipcordTheme.Typography.section)
                .foregroundStyle(RipcordTheme.palette.secondary)
            content
                .font(RipcordTheme.Typography.input)
                .foregroundStyle(RipcordTheme.palette.body)
                .padding(RipcordTheme.Space.md)
                .frame(minHeight: RipcordTheme.Size.touch)
                .background(RipcordTheme.palette.raised, in: outline)
                .overlay(outline.strokeBorder(focused ? RipcordTheme.palette.focus : RipcordTheme.palette.border,
                                              lineWidth: focused ? 2 : 1))
        }
    }
}

struct PrimaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        let colors = RipcordTheme.palette
        let ink = enabled ? colors.onAccent : colors.secondary
        let shape = RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel)
        configuration.label
            .font(RipcordTheme.Typography.title)
            .foregroundStyle(ink)
            .tint(ink)
            .padding(.vertical, RipcordTheme.Space.md)
            .padding(.horizontal, RipcordTheme.Space.lg)
            .frame(maxWidth: .infinity, minHeight: RipcordTheme.Size.touch)
            .background(enabled ? colors.accent : colors.controlHighlight, in: shape)
            .overlay { if !enabled { shape.strokeBorder(colors.border) } }
            .contentShape(Rectangle())
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
    }
}
