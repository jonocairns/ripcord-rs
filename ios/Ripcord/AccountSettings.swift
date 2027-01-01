import CoreImage.CIFilterBuiltins
import SwiftUI
import UniformTypeIdentifiers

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
            .accessibilityIdentifier("twoFactor")
            if PushNotifications.available {
                NavigationLink("Notifications", value: HomeRoute.alerts)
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
    private enum Stage {
        case credentials, verify(TotpSetupOutput, CGImage?), recovery([String]), replacement([String])

        var number: Int {
            switch self {
            case .credentials: 1
            case .verify: 2
            case .recovery, .replacement: 3
            }
        }
    }

    let session: SessionModel
    @Environment(\.dismiss) private var dismiss
    @FocusState private var focused: Bool
    @ScaledMetric(relativeTo: .footnote) private var marker = RipcordTheme.Size.rowMark
    @State private var password = ""
    @State private var code = ""
    @State private var stage = Stage.credentials
    @State private var busy = false
    @State private var failure: String?
    @State private var exporting = false
    @State private var exportFailed = false

    var body: some View {
        let locked = busy || stage.number == 3
        Group {
            switch stage {
            case .credentials where session.state?.me.totpEnabled == true: manage
            case .replacement(let codes):
                Form { Section("Save your recovery codes now") { recovery(codes) } }
            default: setup
            }
        }
        .disabled(busy)
        .navigationTitle("Two-factor sign-in")
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(locked)
        .interactiveDismissDisabled(locked)
    }

    private var setup: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    step(1, "Confirm your password") {
                        if case .credentials = stage {
                            CredentialField(title: "Current password", focused: focused) {
                                SecureField("Current password", text: $password, prompt: Text(""))
                                    .textContentType(.password).focused($focused)
                                    .submitLabel(.continue).onSubmit(beginSetup)
                                    .accessibilityLabel("Current password")
                            }
                            .contentShape(Rectangle()).onTapGesture { focused = true }
                            feedback
                            Button("Continue", action: beginSetup).disabled(password.isEmpty)
                                .padding(.top, RipcordTheme.Space.xs)
                        }
                    }
                    step(2, "Add Ripcord to your authenticator") {
                        if case .verify(let setup, let qr) = stage {
                            if let qr {
                                Text("Scan this QR code with your authenticator on another device.")
                                Image(qr, scale: 1, label: Text("Authenticator QR code"))
                                    .interpolation(.none).resizable().scaledToFit().frame(maxWidth: 240)
                                    .privacySensitive()
                            }
                            Text("On this phone, copy the setup key into your authenticator or enter it manually.")
                            Text(setup.secret).monospaced().privacySensitive()
                                .foregroundStyle(RipcordTheme.palette.body).accessibilityIdentifier("authenticatorKey")
                            CopyButton(title: "Copy key", text: setup.secret)
                            Text("Enter the six-digit code from your authenticator.")
                            CredentialField(title: "Authenticator code", focused: focused) {
                                SecureField("Authenticator code", text: $code, prompt: Text(""))
                                    .textContentType(.oneTimeCode).keyboardType(.numberPad).focused($focused)
                                    .accessibilityLabel("Authenticator code")
                            }
                            .contentShape(Rectangle()).onTapGesture { focused = true }
                            feedback
                            consequences
                            Button("Turn on two-factor sign-in") {
                                run { client in
                                    try await client.confirmTotp(setupToken: setup.setupToken, code: code)
                                    stage = .recovery(setup.recoveryCodes)
                                }
                            }.disabled(code.isEmpty)
                        } else if case .credentials = stage {
                            Text("Scan a QR code or enter a setup key, then confirm with a six-digit code.")
                            consequences
                        }
                    }
                    step(3, "Save your recovery codes") {
                        if case .recovery(let codes) = stage { recovery(codes) }
                        else { Text("Each code signs you in once if you lose your authenticator.") }
                    }
                }
                .font(RipcordTheme.Typography.navigation).foregroundStyle(RipcordTheme.palette.secondary)
                .buttonStyle(PrimaryButtonStyle())
                .padding(RipcordTheme.Space.xl).frame(maxWidth: 480).frame(maxWidth: .infinity)
            }
            .onChange(of: stage.number) { _, number in proxy.scrollTo(number, anchor: .top) }
        }
        .scrollDismissesKeyboard(.interactively)
        .background(RipcordTheme.palette.navigation)
    }

    private func step<Content: View>(_ number: Int, _ title: String, @ViewBuilder content: () -> Content) -> some View {
        let p = RipcordTheme.palette
        let current = stage.number == number
        let complete = stage.number > number
        return HStack(alignment: .top, spacing: RipcordTheme.Space.lg) {
            VStack(spacing: RipcordTheme.Space.sm) {
                Group {
                    if complete { Image(systemName: "checkmark") } else { Text("\(number)") }
                }
                .font(RipcordTheme.Typography.section).foregroundStyle(current ? p.onAccent : p.secondary)
                .frame(width: marker, height: marker)
                .background {
                    if current { Circle().fill(p.accent) } else { Circle().strokeBorder(p.border) }
                }
                if number < 3 { p.controlBorder.frame(width: 1.5) }
            }.accessibilityHidden(true)
            VStack(alignment: .leading, spacing: RipcordTheme.Space.md) {
                Text(title).font(current ? RipcordTheme.Typography.heading : RipcordTheme.Typography.title)
                    .foregroundStyle(current ? p.heading : p.body)
                    .frame(minHeight: marker, alignment: .leading)
                    .accessibilityLabel("Step \(number) of 3, \(title)")
                    .accessibilityValue(complete ? "Completed" : (current ? "Current" : ""))
                    .accessibilityAddTraits(.isHeader)
                    .accessibilityIdentifier("setupStep\(number)")
                content()
            }
            .padding(.bottom, number == 3 ? 0 : RipcordTheme.Space.lg * 2)
        }
        .fixedSize(horizontal: false, vertical: true).id(number)
    }

    private var consequences: some View {
        Text("Changing two-factor sign-in ends calls and signs out other devices.")
            .foregroundStyle(RipcordTheme.palette.body)
    }

    @ViewBuilder private var feedback: some View {
        if busy { ProgressView() }
        if let failure {
            Label(failure, systemImage: "exclamationmark.triangle")
                .foregroundStyle(RipcordTheme.palette.danger).accessibilityIdentifier("twoFactorError")
        }
    }

    @ViewBuilder private func recovery(_ codes: [String]) -> some View {
        let text = codes.joined(separator: "\n")
        Text("Each code signs you in once if you lose your authenticator. You won’t see these codes again.")
        Text(text).monospaced().privacySensitive()
            .foregroundStyle(RipcordTheme.palette.body).accessibilityIdentifier("recoveryCodes")
        CopyButton(title: "Copy all", text: text)
        Button {
            exporting = true
        } label: {
            Label("Save to Files", systemImage: "square.and.arrow.down")
                .frame(minHeight: RipcordTheme.Size.touch)
        }
        .buttonStyle(.borderless)
        .fileExporter(isPresented: $exporting, item: text, contentTypes: [.utf8PlainText],
                      defaultFilename: "Ripcord recovery codes.txt") { result in
            if case .failure = result { exportFailed = true }
        }
        .alert("Couldn’t save recovery codes", isPresented: $exportFailed) {
            Button("OK") {}
        } message: {
            Text("Try saving again or copy the codes to a secure place.")
        }
        Button("I saved my codes") { dismiss() }
    }

    private struct CopyButton: View {
        let title: String
        let text: String
        @State private var copied = false

        var body: some View {
            Button {
                UIPasteboard.general.setItems([[UTType.utf8PlainText.identifier: text]], options: [
                    .localOnly: true, .expirationDate: Date().addingTimeInterval(60),
                ])
                copied = true
            } label: {
                Label(copied ? "Copied" : title, systemImage: copied ? "checkmark" : "doc.on.doc")
                    .frame(minHeight: RipcordTheme.Size.touch)
            }
            .buttonStyle(.borderless)
            .task(id: copied) {
                guard copied else { return }
                try? await Task.sleep(for: .seconds(2))
                copied = false
            }
        }
    }

    private var manage: some View {
        Form {
            Section {
                SecureField("Current password", text: $password).textContentType(.password)
                SecureField("Authenticator code", text: $code).textContentType(.oneTimeCode).keyboardType(.numberPad)
                Button("Replace recovery codes") {
                    run { client in
                        stage = .replacement(try await client.regenerateRecoveryCodes(password: password, code: code))
                    }
                }.disabled(password.isEmpty || code.isEmpty)
                Button("Turn off two-factor sign-in", role: .destructive) {
                    run { client in
                        try await client.disableTotp(password: password, code: code)
                        dismiss()
                    }
                }.disabled(password.isEmpty || code.isEmpty)
            } footer: {
                Text("Changing two-factor sign-in ends calls and signs out other devices. Replacing recovery codes invalidates all previous codes.")
            }
            feedback
        }
    }

    private func beginSetup() {
        guard !password.isEmpty else { return }
        run { client in
            let setup = try await client.setupTotp(password: password)
            guard setup.uri.hasPrefix("otpauth://totp/") else {
                stage = .verify(setup, nil)
                return
            }
            let filter = CIFilter.qrCodeGenerator()
            filter.message = Data(setup.uri.utf8)
            let qr = filter.outputImage.flatMap { image in
                // Keep a four-module white quiet zone even in dark appearance.
                CIContext().createCGImage(image.composited(over: CIImage(color: .white)),
                                          from: image.extent.insetBy(dx: -4, dy: -4))
            }
            stage = .verify(setup, qr)
        }
    }

    private func run(_ action: @escaping @MainActor (Client) async throws -> Void) {
        guard !busy, let client = session.client else { return }
        focused = false
        busy = true
        failure = nil
        Task {
            defer { busy = false }
            do {
                try await action(client)
                password = ""
                code = ""
            } catch {
                if case RipcordError.Api(_, _, "setupToken"?, _) = error {
                    stage = .credentials
                    code = ""
                }
                failure = SessionModel.message(for: error)
            }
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
                    .disabled(password.isEmpty || (passwordReset && !SessionModel.validNewPassword(temporary))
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
