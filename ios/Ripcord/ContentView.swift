import SwiftUI

/// Picks the screen for where the session stands.
struct ContentView: View {
    let session: SessionModel

    var body: some View {
        Group {
            switch session.phase {
            case .signedOut:
                SignInView(session: session)
            case .resuming:
                ResumeView(session: session, problem: nil)
            case .offline(let problem):
                ResumeView(session: session, problem: problem)
            case .signedIn:
                if session.state?.me.mustChangePassword == true {
                    ChangePasswordView(session: session)
                } else {
                    ChannelListView(session: session)
                }
            }
        }
        .foregroundStyle(RipcordTheme.palette.body)
    }
}

/// Shown while the saved session connects, and when it could not.
private struct ResumeView: View {
    let session: SessionModel
    let problem: String?

    var body: some View {
        ScrollView {
            VStack(spacing: RipcordTheme.Space.lg) {
                Image("RipcordLogo").resizable().scaledToFit().frame(width: 76, height: 60)
                    .foregroundStyle(RipcordTheme.palette.accent)
                    .accessibilityHidden(true)
                if let problem {
                    Label(problem, systemImage: "wifi.exclamationmark")
                        .multilineTextAlignment(.center)
                        .foregroundStyle(RipcordTheme.palette.danger)
                        .accessibilityIdentifier("resumeError")
                    Button("Try again") { Task { await session.retry() } }
                        .buttonStyle(PrimaryButtonStyle())
                        .disabled(session.busy)
                    Button(role: .destructive) { Task { await session.signOut() } } label: {
                        Text("Sign out").frame(minHeight: RipcordTheme.Size.touch)
                            .foregroundStyle(RipcordTheme.palette.danger)
                    }
                    .disabled(session.busy)
                } else {
                    ProgressView("Connecting…")
                        .foregroundStyle(RipcordTheme.palette.secondary)
                }
            }
            .font(RipcordTheme.Typography.label)
            .padding(RipcordTheme.Space.xl)
            .frame(maxWidth: 480)
            .frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(.center)
        .background(RipcordTheme.palette.navigation)
    }
}
