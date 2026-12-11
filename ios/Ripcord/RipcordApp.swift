import SwiftUI

@main
struct RipcordApp: App {
    @State private var session = SessionModel()

    var body: some Scene {
        WindowGroup {
            ContentView(session: session)
                .tint(RipcordTheme.accent)
                .task {
                    // The unit tests run inside the app; they bring their own
                    // sessions.
                    guard ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] == nil
                    else { return }
                    await session.resume()
                }
        }
    }
}
