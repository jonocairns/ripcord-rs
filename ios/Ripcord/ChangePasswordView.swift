import SwiftUI

/// Shown while `me.mustChangePassword` is set, when the server allows
/// nothing but a password change.
struct ChangePasswordView: View {
    let session: SessionModel
    @State private var current = ""
    @State private var new = ""
    @State private var confirmation = ""

    private var mismatch: Bool { !confirmation.isEmpty && new != confirmation }
    private var canSubmit: Bool {
        !session.busy && !current.isEmpty && new.count >= 4 && new == confirmation
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                Text("Choose a new password").font(RipcordTheme.Typography.heading)
                    .foregroundStyle(RipcordTheme.palette.heading)
                Text("A server owner reset your password. Choose your own to continue.")
                    .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
                secure("Current password", $current, id: "currentPassword")
                secure("New password", $new, id: "newPassword")
                secure("Confirm new password", $confirmation, id: "confirmPassword")
                if mismatch {
                    Text("The new passwords don't match.")
                        .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.danger)
                }
                if let error = session.errorMessage {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.danger)
                        .accessibilityIdentifier("changePasswordError")
                }
                Button {
                    Task {
                        if await session.changePassword(current: current, new: new) {
                            current = ""
                            new = ""
                            confirmation = ""
                        }
                    }
                } label: {
                    HStack {
                        Text("Change password")
                        if session.busy { ProgressView() }
                    }
                }
                .buttonStyle(PrimaryButtonStyle())
                .disabled(!canSubmit)
                .accessibilityIdentifier("changePassword")
                Button(role: .destructive) { Task { await session.signOut() } } label: {
                    Text("Sign out").frame(minHeight: RipcordTheme.Size.touch)
                        .foregroundStyle(session.busy ? RipcordTheme.palette.secondary : RipcordTheme.palette.danger)
                }
                .disabled(session.busy)
            }
            .padding(RipcordTheme.Space.xl)
            .frame(maxWidth: 480)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(RipcordTheme.palette.navigation)
    }

    private func secure(_ title: String, _ text: Binding<String>, id: String) -> some View {
        CredentialField(title: title) {
            SecureField(title, text: text, prompt: Text(title).foregroundColor(RipcordTheme.palette.secondary))
                .textContentType(id == "currentPassword" ? .password : .newPassword)
                .accessibilityIdentifier(id)
        }
    }
}
