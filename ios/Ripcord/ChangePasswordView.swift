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
            VStack(alignment: .leading, spacing: 18) {
                Text("Choose a new password").font(.title2.bold())
                Text("A server owner reset your password. Choose your own to continue.")
                    .font(.callout).foregroundStyle(RipcordTheme.muted)
                secure("Current password", $current, id: "currentPassword")
                secure("New password", $new, id: "newPassword")
                secure("Confirm new password", $confirmation, id: "confirmPassword")
                if mismatch {
                    Text("The new passwords don't match.")
                        .font(.callout).foregroundStyle(RipcordTheme.danger)
                }
                if let error = session.errorMessage {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.callout).foregroundStyle(RipcordTheme.danger)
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
                        Spacer()
                        Text("Change password").bold()
                        Spacer()
                        if session.busy { ProgressView() }
                    }
                    .frame(minHeight: 28)
                }
                .buttonStyle(.borderedProminent)
                .foregroundStyle(canSubmit ? RipcordTheme.onAccent : RipcordTheme.muted)
                .disabled(!canSubmit)
                .accessibilityIdentifier("changePassword")
                Button("Sign out", role: .destructive) { Task { await session.signOut() } }
                    .disabled(session.busy)
            }
            .padding(24)
            .frame(maxWidth: 480)
            .frame(maxWidth: .infinity)
        }
        .background(RipcordTheme.sidebar)
    }

    private func secure(_ title: String, _ text: Binding<String>, id: String) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title).font(.caption.weight(.semibold)).foregroundStyle(RipcordTheme.muted)
            SecureField(title, text: text)
                .textContentType(id == "currentPassword" ? .password : .newPassword)
                .padding(14)
                .background(RipcordTheme.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(RipcordTheme.border))
                .accessibilityIdentifier(id)
        }
    }
}
