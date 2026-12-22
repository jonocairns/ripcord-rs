import SwiftUI

struct SettingsSection<Content: View>: View {
    let title: String
    @ViewBuilder let content: Content

    var body: some View {
        Section {
            content
        } header: {
            Text(title).font(RipcordTheme.Typography.section).foregroundStyle(RipcordTheme.palette.secondary)
        }
        .listRowBackground(RipcordTheme.palette.raised)
    }
}

struct AccountSettings: View {
    let session: SessionModel
    @State private var confirming = false

    var body: some View {
        SettingsSection(title: "Account") {
            NavigationLink("Change password", value: HomeRoute.password)
            NavigationLink(value: HomeRoute.twoFactor) {
                LabeledContent("Two-factor sign-in") {
                    Text(session.state?.me.totpEnabled == true ? "On" : "Off")
                        .foregroundStyle(RipcordTheme.palette.secondary)
                }
            }
            ForEach(session.state?.me.resetNotices ?? [], id: \.self) { Text($0) }
        }
        SettingsSection(title: "Sessions") {
            Button("Sign out on this device", role: .destructive) { Task { await session.signOut() } }
                .foregroundStyle(RipcordTheme.palette.danger)
            Button("Sign out everywhere", role: .destructive) { confirming = true }
                .foregroundStyle(RipcordTheme.palette.danger)
                .accessibilityIdentifier("signOutEverywhere")
                .confirmationDialog("Sign out everywhere?", isPresented: $confirming, titleVisibility: .visible) {
                    Button("Sign out on all devices", role: .destructive) { Task { await session.signOutEverywhere() } }
                } message: {
                    Text("This ends your calls and signs you out of this server on every device. Your account and messages stay here.")
                }
            if let error = session.errorMessage { Text(error).foregroundStyle(RipcordTheme.palette.danger) }
        }
        .disabled(session.busy)
    }
}

struct TwoFactorView: View {
    let session: SessionModel
    @Environment(\.dismiss) private var dismiss
    @State private var password = ""
    @State private var code = ""
    @State private var setup: TotpSetupOutput?
    @State private var codes: [String] = []
    @State private var busy = false
    @State private var failure: String?

    var body: some View {
        Form {
            if !codes.isEmpty {
                Section("Save your recovery codes now") {
                    Text("Each code signs you in once if you lose your authenticator. You won’t see these codes again.")
                    Text(codes.joined(separator: "\n")).monospaced().textSelection(.enabled).privacySensitive()
                    Button("I saved my codes") { dismiss() }
                }
            } else if let setup {
                Section("Enter this key in your authenticator") {
                    Text(setup.secret).monospaced().textSelection(.enabled).privacySensitive()
                    codeField
                    Button("Turn on two-factor sign-in") {
                        run { client in
                            try await client.confirmTotp(setupToken: setup.setupToken, code: code)
                            codes = setup.recoveryCodes
                            self.setup = nil
                        }
                    }.disabled(code.isEmpty)
                }
            } else {
                Section {
                    SecureField("Current password", text: $password).textContentType(.password)
                    if session.state?.me.totpEnabled == true {
                        codeField
                        Button("Replace recovery codes") {
                            run { client in
                                codes = try await client.regenerateRecoveryCodes(password: password, code: code)
                            }
                        }.disabled(password.isEmpty || code.isEmpty)
                        Button("Turn off two-factor sign-in", role: .destructive) {
                            run { client in
                                try await client.disableTotp(password: password, code: code)
                                dismiss()
                            }
                        }.disabled(password.isEmpty || code.isEmpty)
                    } else {
                        Button("Set up an authenticator") {
                            run { client in setup = try await client.setupTotp(password: password) }
                        }.disabled(password.isEmpty)
                    }
                } footer: {
                    Text("Changing two-factor sign-in ends calls and signs out other devices. Replacing recovery codes invalidates all previous codes.")
                }
            }
            if busy { ProgressView() }
            if let failure { Text(failure).foregroundStyle(RipcordTheme.palette.danger) }
        }
        .disabled(busy)
        .navigationTitle("Two-factor sign-in")
        .navigationBarBackButtonHidden(busy || !codes.isEmpty)
        .interactiveDismissDisabled(busy || !codes.isEmpty)
    }

    private var codeField: some View {
        SecureField("Authenticator code", text: $code).textContentType(.oneTimeCode).keyboardType(.numberPad)
    }

    private func run(_ action: @escaping @MainActor (Client) async throws -> Void) {
        guard !busy, let client = session.client else { return }
        busy = true
        failure = nil
        Task {
            defer { busy = false }
            do {
                try await action(client)
                password = ""
                code = ""
            } catch { failure = SessionModel.message(for: error) }
        }
    }
}

struct OwnerResetView: View {
    let session: SessionModel
    let member: Member
    @Environment(\.dismiss) private var dismiss
    @State private var passwordReset = true
    @State private var temporary = ""
    @State private var password = ""
    @State private var code = ""
    @State private var confirming = false
    @State private var busy = false
    @State private var failure: String?

    var body: some View {
        Form {
            Section {
                Picker("Reset", selection: $passwordReset) {
                    Text("Password").tag(true)
                    Text("Two-factor sign-in").tag(false)
                }
                if passwordReset {
                    SecureField("Temporary password (8–128 characters)", text: $temporary)
                }
            } header: { Text("\(member.name) (#\(member.id))") }
            Section("Confirm your identity") {
                SecureField("Your password", text: $password).textContentType(.password)
                if session.state?.me.totpEnabled == true {
                    SecureField("Your authenticator or recovery code", text: $code)
                        .textContentType(.oneTimeCode).textInputAutocapitalization(.never)
                }
                Button(passwordReset ? "Reset password" : "Reset 2FA", role: .destructive) { confirming = true }
                    .disabled(password.isEmpty || (passwordReset && !(8...128).contains(temporary.count))
                        || (session.state?.me.totpEnabled == true && code.isEmpty))
                    .confirmationDialog("Sign out \(member.name) on all devices?", isPresented: $confirming, titleVisibility: .visible) {
                        Button(passwordReset ? "Reset password" : "Reset 2FA", role: .destructive) { reset() }
                    } message: {
                        Text(passwordReset ? "They must replace the temporary password at sign-in. Their 2FA stays on if enabled."
                            : "Their recovery codes will stop working. They can sign in with just their password.")
                    }
            }
            if busy { ProgressView() }
            if let failure { Text(failure).foregroundStyle(RipcordTheme.palette.danger) }
        }
        .disabled(busy)
        .navigationTitle("Account access")
    }

    private func reset() {
        guard let client = session.client, !busy else { return }
        busy = true
        failure = nil
        Task {
            defer { busy = false; password = ""; code = "" }
            do {
                if passwordReset {
                    try await client.resetUserPassword(userId: member.id, ownerPassword: password, ownerCode: code, newPassword: temporary)
                } else {
                    try await client.resetUserTotp(userId: member.id, ownerPassword: password, ownerCode: code)
                }
                dismiss()
            } catch { failure = SessionModel.message(for: error) }
        }
    }
}
