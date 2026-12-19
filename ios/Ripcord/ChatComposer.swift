import SwiftUI

/// Draft ownership, photo picking and submission stay with the conversation.
struct ChatComposer: View {
    enum Action {
        case send, save, retry

        var icon: String {
            switch self {
            case .send: "arrow.up"
            case .save: "checkmark"
            case .retry: "arrow.clockwise"
            }
        }

        var label: String {
            switch self {
            case .send: "Send message"
            case .save: "Save edit"
            case .retry: "Retry"
            }
        }
    }

    let title: String
    @Binding var text: String
    @FocusState.Binding var focused: Bool
    var action: Action = .send
    var hasAttachments = false
    var canSubmit = true
    var attach: (() -> Void)?
    let submit: () -> Void
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        let p = RipcordTheme.palette
        let shape = RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel)
        let outline = contrast == .increased ? p.border : p.controlBorder
        let shortPrompt = dynamicTypeSize.isAccessibilitySize || title.count > 24
        let hasContent = hasAttachments || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        HStack(alignment: .bottom, spacing: RipcordTheme.Space.xs) {
            if let attach {
                Button(action: attach) {
                    Image(systemName: "plus.circle.fill")
                        .font(RipcordTheme.Typography.heading)
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .foregroundStyle(p.secondary)
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Attach a photo")
                .accessibilityIdentifier("attachPhoto")
            }
            TextField(
                "Message \(title)", text: $text,
                prompt: Text(shortPrompt ? "Message" : "Message \(title)").foregroundColor(p.secondary),
                axis: .vertical
            )
            .lineLimit(1...5)
            .font(RipcordTheme.Typography.input)
            .foregroundStyle(p.body)
            .tint(p.accent)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.vertical, RipcordTheme.Space.sm)
            .frame(minHeight: RipcordTheme.Size.touch)
            .focused($focused)
            .accessibilityIdentifier("messageInput")
            if hasContent {
                Button(action: submit) {
                    Image(systemName: action.icon)
                        .font(RipcordTheme.Typography.title)
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .foregroundStyle(canSubmit ? p.onAccent : p.secondary)
                        .frame(width: 32, height: 32)
                        .background(canSubmit ? p.accent : p.controlHighlight, in: Circle())
                        .frame(width: RipcordTheme.Size.touch, height: RipcordTheme.Size.touch)
                        .contentShape(Rectangle())
                }
                .disabled(!canSubmit)
                .accessibilityLabel(action.label)
                .accessibilityIdentifier("sendMessage")
            }
        }
        .buttonStyle(.plain)
        .padding(.leading, attach == nil ? RipcordTheme.Space.lg : RipcordTheme.Space.xs)
        .padding(.trailing, hasContent ? RipcordTheme.Space.xs : RipcordTheme.Space.lg)
        .padding(.vertical, RipcordTheme.Space.xs)
        .background(p.raised, in: shape)
        .overlay(shape.strokeBorder(focused ? p.focus : outline))
    }
}
