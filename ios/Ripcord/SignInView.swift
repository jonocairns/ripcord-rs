import SwiftUI

/// The sign-in form: server, identity, and password, with an optional invite,
/// the join password when the server has one, and then the 2FA code step.
struct SignInView: View {
    @Bindable var session: SessionModel
    @FocusState private var focus: Field?
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    private enum Field: Hashable {
        case server, identity, password, invite, joinPassword, code
    }

    private var verifying: Bool { session.challengeToken != nil }

    private var canSubmit: Bool {
        guard !session.busy else { return false }
        if verifying { return !session.code.trimmingCharacters(in: .whitespaces).isEmpty }
        return !session.serverURL.isEmpty && !session.identity.isEmpty && !session.password.isEmpty
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                branding
                VStack(alignment: .leading, spacing: 18) {
                    if verifying {
                        codeStep
                    } else {
                        credentials
                    }
                    if let error = session.errorMessage {
                        Label(error, systemImage: "exclamationmark.triangle")
                            .font(.callout)
                            .foregroundStyle(RipcordTheme.danger)
                            .padding(12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(
                                RipcordTheme.dangerSurface, in: RoundedRectangle(cornerRadius: 10)
                            )
                            .accessibilityIdentifier("signInError")
                    }
                    Button(action: submit) {
                        HStack {
                            Spacer()
                            Text(verifying ? "Verify" : "Sign in").bold()
                            Spacer()
                            if session.busy { ProgressView() }
                        }
                        .frame(minHeight: 28)
                    }
                    .buttonStyle(.borderedProminent)
                    .buttonBorderShape(.roundedRectangle)
                    .foregroundStyle(canSubmit ? RipcordTheme.onAccent : RipcordTheme.muted)
                    .disabled(!canSubmit)
                    .accessibilityIdentifier("signIn")
                }
            }
            .padding(24)
            .frame(maxWidth: 480)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(RipcordTheme.sidebar)
        // Fetches the server's details once the address has settled, to learn
        // whether it has a join password.
        .task(id: session.serverURL) {
            try? await Task.sleep(for: .milliseconds(400))
            guard !Task.isCancelled else { return }
            await session.loadServerInfo()
        }
    }

    private var branding: some View {
        let layout =
            dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(HStackLayout(spacing: 16))
            : AnyLayout(VStackLayout(alignment: .leading, spacing: 16))
        return layout {
            Image("RipcordLogo").resizable().scaledToFit()
                .frame(width: dynamicTypeSize.isAccessibilitySize ? 48 : 76, height: 60)
                .accessibilityHidden(true)
            Text(Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String ?? "Ripcord")
                .font(dynamicTypeSize.isAccessibilitySize ? .title2.bold() : .largeTitle.bold())
                .tracking(-1)
            if !dynamicTypeSize.isAccessibilitySize {
                Text("Your people. Your server.").font(.title3.weight(.medium))
                Text("Sign in to catch up with your server.")
                    .font(.subheadline).foregroundStyle(RipcordTheme.muted)
            }
        }
        .padding(.top, 16)
    }

    @ViewBuilder private var credentials: some View {
        field("Server URL") {
            TextField("Server URL", text: $session.serverURL, prompt: prompt("https://your-server.example"))
                .textContentType(.URL).keyboardType(.URL)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .focused($focus, equals: .server).submitLabel(.next)
                .onSubmit { focus = .identity }
                .accessibilityIdentifier("serverURL")
        }
        field("Username or email") {
            TextField("Username or email", text: $session.identity, prompt: prompt("Username or email"))
                .textContentType(.username)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .focused($focus, equals: .identity).submitLabel(.next)
                .onSubmit { focus = .password }
                .accessibilityIdentifier("identity")
        }
        field("Password") {
            SecureField("Password", text: $session.password, prompt: prompt("Password"))
                .textContentType(.password)
                .focused($focus, equals: .password)
                .submitLabel(session.needsJoinPassword ? .next : .go)
                .onSubmit {
                    if session.needsJoinPassword { focus = .joinPassword } else { submit() }
                }
                .accessibilityIdentifier("password")
        }
        if session.needsJoinPassword {
            field("Server join password") {
                SecureField("Server join password", text: $session.joinPassword, prompt: prompt("Join password"))
                    .focused($focus, equals: .joinPassword).submitLabel(.go)
                    .onSubmit(submit)
                    .accessibilityIdentifier("joinPassword")
            }
        }
        field("Invite code (optional)") {
            TextField("Invite code", text: $session.invite, prompt: prompt("Only for invite-only servers"))
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .focused($focus, equals: .invite)
                .accessibilityIdentifier("invite")
        }
    }

    @ViewBuilder private var codeStep: some View {
        Text("Enter the code from your authenticator app for \(session.identity).")
            .font(.callout).foregroundStyle(RipcordTheme.muted)
        field(session.useRecoveryCode ? "Recovery code" : "Two-factor code") {
            TextField("Code", text: $session.code, prompt: prompt(session.useRecoveryCode ? "Recovery code" : "123456"))
                .textContentType(.oneTimeCode)
                .keyboardType(session.useRecoveryCode ? .asciiCapable : .numberPad)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .focused($focus, equals: .code)
                .onSubmit(submit)
                .accessibilityIdentifier("code")
        }
        Toggle("Use a recovery code", isOn: $session.useRecoveryCode)
            .font(.callout)
            .accessibilityIdentifier("useRecoveryCode")
        Button("Start over") { session.startOver() }
            .font(.callout)
            .accessibilityIdentifier("startOver")
    }

    private func submit() {
        guard canSubmit else { return }
        focus = nil
        Task { await session.signIn() }
    }

    private func prompt(_ text: String) -> Text {
        Text(text).foregroundColor(RipcordTheme.muted)
    }

    private func field<Content: View>(_ title: String, @ViewBuilder field: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title).font(.caption.weight(.semibold)).foregroundStyle(RipcordTheme.muted)
            field().font(.body).padding(14)
                .background(RipcordTheme.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(RipcordTheme.border))
        }
    }
}

#Preview("Sign in · Light") {
    SignInView(session: SessionModel(store: KeychainStore(service: "preview")))
        .tint(RipcordTheme.accent).foregroundStyle(RipcordTheme.text)
        .preferredColorScheme(.light)
}

#Preview("Sign in · Dark · Accessibility") {
    SignInView(session: SessionModel(store: KeychainStore(service: "preview")))
        .tint(RipcordTheme.accent).foregroundStyle(RipcordTheme.text)
        .preferredColorScheme(.dark).dynamicTypeSize(.accessibility3)
}
