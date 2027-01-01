import SwiftUI

/// Shown while `me.mustChangePassword` is set, when the server allows
/// nothing but a password change.
struct ChangePasswordView: View {
    let session: SessionModel
    @Environment(\.dismiss) private var dismiss
    private var required: Bool { session.state?.me.mustChangePassword == true }
    @State private var current = ""
    @State private var new = ""
    @State private var confirmation = ""

    private var mismatch: Bool { !confirmation.isEmpty && new != confirmation }
    private var canSubmit: Bool {
        !session.busy && !current.isEmpty && SessionModel.validNewPassword(new) && new == confirmation
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                Text("Choose a new password").font(RipcordTheme.Typography.heading)
                    .foregroundStyle(RipcordTheme.palette.heading)
                if required {
                    ForEach(session.state?.me.resetNotices ?? [], id: \.self) { Text($0) }
                }
                Text(required ? "Replace your temporary password to continue." : "This ends calls and signs out your other devices.")
                    .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
                secure("Current password", $current, id: "currentPassword")
                secure("New password (8–128 characters)", $new, id: "newPassword")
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
                    let forced = required
                    Task {
                        if await session.changePassword(current: current, new: new) {
                            current = ""
                            new = ""
                            confirmation = ""
                            if !forced { dismiss() }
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
                if required {
                    Button(role: .destructive) { Task { await session.signOut() } } label: {
                        Text("Sign out").frame(minHeight: RipcordTheme.Size.touch)
                            .foregroundStyle(session.busy ? RipcordTheme.palette.secondary : RipcordTheme.palette.danger)
                    }
                    .disabled(session.busy)
                }
            }
            .padding(RipcordTheme.Space.xl)
            .frame(maxWidth: 480)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .onDisappear { if session.phase == .signedIn { session.errorMessage = nil } }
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
