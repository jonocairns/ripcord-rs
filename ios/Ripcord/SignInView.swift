import SwiftUI

struct ErrorBanner: View {
    let message: String

    var body: some View {
        Label(message, systemImage: "exclamationmark.triangle")
            .font(RipcordTheme.Typography.label)
            .foregroundStyle(RipcordTheme.palette.danger)
            .padding(RipcordTheme.Space.md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RipcordTheme.palette.dangerSurface,
                        in: RoundedRectangle(cornerRadius: RipcordTheme.Radius.panel))
    }
}

/// The sign-in form: server, identity, and password, with an optional invite,
/// the join password when the server has one, and then the 2FA code step.
struct SignInView: View {
    @Bindable var session: SessionModel
    @FocusState private var focus: Field?
    @State private var registering = false
    @State private var editedName: String?
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    #if DEBUG
        @State private var showLibrary = false
    #endif

    private enum Field: Hashable {
        case server, identity, displayName, password, invite, joinPassword, code
    }

    private var verifying: Bool { session.challengeToken != nil }
    private var server: ServerInfo? {
        session.infoURL == SessionModel.normalized(session.serverURL) ? session.serverInfo : nil
    }
    private var creatingAccount: Bool { registering && server?.separateRegistration == true }
    private var showsName: Bool { registering && server?.registrationName == true }
    private var displayName: String { editedName ?? suggestedDisplayName(identity: session.identity) }

    private var canSubmit: Bool {
        guard !session.busy else { return false }
        if verifying { return !session.code.trimmingCharacters(in: .whitespaces).isEmpty }
        if creatingAccount && !SessionModel.validNewPassword(session.password) { return false }
        return !session.serverURL.isEmpty && !session.identity.isEmpty && !session.password.isEmpty
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: RipcordTheme.Space.xl) {
                branding
                VStack(alignment: .leading, spacing: RipcordTheme.Space.lg) {
                    if verifying {
                        Text(SessionModel.normalized(session.serverURL) ?? session.serverURL)
                            .font(RipcordTheme.Typography.label)
                        codeStep
                    } else {
                        credentials
                            .disabled(session.busy)
                        Text(trustNotice())
                            .font(RipcordTheme.Typography.caption)
                            .foregroundStyle(RipcordTheme.palette.secondary)
                            .accessibilityIdentifier("trustNotice")
                    }
                    if let error = session.errorMessage {
                        ErrorBanner(message: error).accessibilityIdentifier("signInError")
                    }
                    Button(action: submit) {
                        HStack {
                            Text(verifying ? "Verify" : registering ? "Create account" : "Sign in")
                            if session.busy { ProgressView() }
                        }
                    }
                    .buttonStyle(PrimaryButtonStyle())
                    .disabled(!canSubmit)
                    .accessibilityIdentifier("signIn")
                    #if DEBUG
                        Menu("Developer", systemImage: "hammer") {
                            Button("Component library", systemImage: "square.grid.2x2") {
                                focus = nil
                                showLibrary = true
                            }
                        }
                        .font(RipcordTheme.Typography.label)
                        .frame(minHeight: RipcordTheme.Size.touch)
                        .sheet(isPresented: $showLibrary) { ComponentLibrary() }
                    #endif
                }
            }
            .padding(RipcordTheme.Space.xl)
            .frame(maxWidth: 480)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(RipcordTheme.palette.navigation)
        .onChange(of: session.serverURL) {
            registering = false
            editedName = nil
        }
        // Fetches the server's details once the address has settled, to learn
        // whether it has a join password.
        .task(id: session.serverURL) {
            try? await Task.sleep(for: .milliseconds(400))
            guard !Task.isCancelled else { return }
            await session.loadServerInfo()
        }
    }

    private var branding: some View {
        VStack(alignment: .leading, spacing: RipcordTheme.Space.md) {
            HStack(spacing: RipcordTheme.Space.md) {
                Image("RipcordLogo").resizable().scaledToFit()
                    .frame(width: 42, height: 36)
                    .foregroundStyle(RipcordTheme.palette.accent)
                    .accessibilityHidden(true)
                Text(Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String ?? "Ripcord")
                    .font(dynamicTypeSize.isAccessibilitySize ? RipcordTheme.Typography.heading : .largeTitle.bold())
                    .foregroundStyle(RipcordTheme.palette.heading)
            }
            if !dynamicTypeSize.isAccessibilitySize {
                Text(registering ? "Create an account on this server." : "Sign in to catch up with your server.")
                    .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
            }
        }
        .padding(.top, RipcordTheme.Space.lg)
    }

    @ViewBuilder private var credentials: some View {
        CredentialField(title: "Server URL") {
            TextField("Server URL", text: $session.serverURL, prompt: prompt("https://your-server.example"))
                .textContentType(.URL).keyboardType(.URL)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .focused($focus, equals: .server).submitLabel(.next)
                .onSubmit { focus = .identity }
                .accessibilityIdentifier("serverURL")
        }
        if server?.separateRegistration == true {
            Picker("Account", selection: $registering) {
                Text("Sign in").tag(false)
                Text("Create account").tag(true)
            }
            .pickerStyle(.segmented)
            .onChange(of: registering) { session.errorMessage = nil }
        } else if server != nil {
            Text("This older server creates an account if it doesn’t recognise your username. Check the spelling before you continue.")
                .font(RipcordTheme.Typography.caption).foregroundStyle(RipcordTheme.palette.secondary)
        }
        CredentialField(title: "Username or email") {
            TextField("Username or email", text: $session.identity, prompt: prompt("Username or email"))
                .textContentType(.username)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .focused($focus, equals: .identity).submitLabel(.next)
                .onSubmit { focus = showsName ? .displayName : .password }
                .accessibilityIdentifier("identity")
        }
        if showsName {
            CredentialField(title: "Public display name") {
                TextField("Public display name", text: Binding(get: { displayName }, set: { editedName = $0 }))
                    .autocorrectionDisabled().textInputAutocapitalization(.never)
                    .focused($focus, equals: .displayName).submitLabel(.next)
                    .onSubmit { focus = .password }
                    .accessibilityIdentifier("displayName")
            }
        }
        CredentialField(title: creatingAccount ? "Password (8–128 characters)" : "Password") {
            SecureField("Password", text: $session.password, prompt: prompt("Password"))
                .textContentType(creatingAccount ? .newPassword : .password)
                .focused($focus, equals: .password)
                .submitLabel(session.needsJoinPassword ? .next : .go)
                .onSubmit {
                    if session.needsJoinPassword { focus = .joinPassword } else { submit() }
                }
                .accessibilityIdentifier("password")
        }
        if session.needsJoinPassword {
            CredentialField(title: "Server join password") {
                SecureField("Server join password", text: $session.joinPassword, prompt: prompt("Join password"))
                    .focused($focus, equals: .joinPassword).submitLabel(.go)
                    .onSubmit(submit)
                    .accessibilityIdentifier("joinPassword")
            }
        }
        if registering || server?.separateRegistration == false {
            let required = registering && server?.allowNewUsers == false
            CredentialField(title: required ? "Invite code (required)" : "Invite code (optional)") {
                TextField("Invite code", text: $session.invite, prompt: prompt("Only for invite-only servers"))
                    .autocorrectionDisabled().textInputAutocapitalization(.never)
                    .focused($focus, equals: .invite)
                    .accessibilityIdentifier("invite")
            }
        }
    }

    @ViewBuilder private var codeStep: some View {
        Text("Enter the code from your authenticator app for \(session.identity).")
            .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
        CredentialField(title: session.useRecoveryCode ? "Recovery code" : "Two-factor code") {
            TextField("Code", text: $session.code, prompt: prompt(session.useRecoveryCode ? "Recovery code" : "123456"))
                .textContentType(.oneTimeCode)
                .keyboardType(session.useRecoveryCode ? .asciiCapable : .numberPad)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .focused($focus, equals: .code)
                .onSubmit(submit)
                .accessibilityIdentifier("code")
        }
        Toggle("Use a recovery code", isOn: $session.useRecoveryCode)
            .font(RipcordTheme.Typography.label)
            .accessibilityIdentifier("useRecoveryCode")
        Button { session.startOver() } label: {
            Text("Start over").font(RipcordTheme.Typography.label)
                .frame(minHeight: RipcordTheme.Size.touch)
        }
        .accessibilityIdentifier("startOver")
    }

    private func submit() {
        guard canSubmit else { return }
        focus = nil
        Task {
            await session.signIn(
                mode: registering ? .register : .signIn,
                displayName: showsName ? displayName : nil)
        }
    }

    private func prompt(_ text: String) -> Text {
        Text(text).foregroundColor(RipcordTheme.palette.secondary)
    }
}

#Preview("Sign in · Light") {
    SignInView(session: SessionModel(store: KeychainStore(service: "preview")))
        .tint(RipcordTheme.palette.accent).foregroundStyle(RipcordTheme.palette.body)
        .preferredColorScheme(.light)
}

#Preview("Sign in · Dark · Accessibility") {
    SignInView(session: SessionModel(store: KeychainStore(service: "preview")))
        .tint(RipcordTheme.palette.accent).foregroundStyle(RipcordTheme.palette.body)
        .preferredColorScheme(.dark).dynamicTypeSize(.accessibility3)
}
