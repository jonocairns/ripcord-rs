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
                ConnectingView()
            case .offline(let problem):
                OfflineView(session: session, problem: problem)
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

struct ConnectingView: View {
    var body: some View {
        ZStack {
            RipcordTheme.palette.navigation
            RipcordMark()
            HStack(spacing: RipcordTheme.Space.sm) {
                ProgressView().tint(RipcordTheme.palette.secondary).accessibilityHidden(true)
                Text("Connecting…")
            }
            .font(RipcordTheme.Typography.label).foregroundStyle(RipcordTheme.palette.secondary)
            .offset(y: RipcordTheme.Size.mark + RipcordTheme.Space.sm)
        }
        .ignoresSafeArea()
    }
}

private struct OfflineView: View {
    let session: SessionModel
    let problem: String

    var body: some View {
        ScrollView {
            VStack(spacing: RipcordTheme.Space.lg) {
                RipcordMark()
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
