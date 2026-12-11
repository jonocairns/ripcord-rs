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
        .foregroundStyle(RipcordTheme.text)
    }
}

/// Shown while the saved session connects, and when it could not.
private struct ResumeView: View {
    let session: SessionModel
    let problem: String?

    var body: some View {
        VStack(spacing: 20) {
            Image("RipcordLogo").resizable().scaledToFit().frame(width: 76, height: 60)
                .accessibilityHidden(true)
            if let problem {
                Label(problem, systemImage: "wifi.exclamationmark")
                    .multilineTextAlignment(.center)
                    .foregroundStyle(RipcordTheme.danger)
                    .accessibilityIdentifier("resumeError")
                Button("Try again") { Task { await session.retry() } }
                    .buttonStyle(.borderedProminent)
                    .foregroundStyle(RipcordTheme.onAccent)
                    .disabled(session.busy)
                Button("Sign out", role: .destructive) { Task { await session.signOut() } }
                    .disabled(session.busy)
            } else {
                ProgressView("Connecting…")
                    .foregroundStyle(RipcordTheme.muted)
            }
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(RipcordTheme.sidebar)
    }
}
