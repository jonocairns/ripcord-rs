import AVFoundation
import LiveKit
import SwiftUI

@main
struct RipcordApp: App {
    @UIApplicationDelegateAdaptor(PushNotifications.self) private var notifications
    @State private var session = SessionModel()
    @Environment(\.scenePhase) private var scenePhase

    init() {
        // SDK debug spans include room, participant and network details.
        LiveKitSDK.disableLogging()
        // A Control Center broadcast must never publish into a Room by itself.
        BroadcastManager.shared.shouldPublishTrack = false
        VoiceActivity.endPreviousCalls()
    }

    var body: some Scene {
        WindowGroup {
            ContentView(session: session)
                .environmentObject(notifications)
                .tint(RipcordTheme.palette.accent)
                .onChange(of: session.phase) { _, phase in
                    if phase == .signedOut { notifications.reset() }
                }
                .task {
                    // The unit tests run inside the app; they bring their own
                    // sessions.
                    guard ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] == nil
                    else { return }
                    await session.resume()
                    if session.phase == .signedOut { notifications.reset() }
                }
                .onReceive(NotificationCenter.default.publisher(for: AVCaptureSession.wasInterruptedNotification)
                    .merge(with: NotificationCenter.default.publisher(for: AVCaptureSession.runtimeErrorNotification))
                    .receive(on: DispatchQueue.main)) { _ in
                    session.voice?.camera.stop(interrupted: true)
                }
                .onReceive(
                    NotificationCenter.default.publisher(for: AVAudioSession.routeChangeNotification)
                        .receive(on: DispatchQueue.main)
                ) { _ in
                    session.voice?.refreshAudioRoute()
                }
                .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.interruptionNotification)
                    .receive(on: DispatchQueue.main)) { note in
                    if note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt == AVAudioSession.InterruptionType.began.rawValue {
                        session.voice?.screen.stop(interrupted: true)
                    }
                }
                // A session that could not connect tries again when the user
                // comes back to the app.
                .onChange(of: scenePhase) { _, phase in
                    if phase == .background {
                        session.voice?.camera.stop(interrupted: true)
                        session.voice?.screen.cancelPending()
                        session.backgrounded = true
                    } else if phase == .active {
                        session.backgrounded = false
                        session.voice?.refreshAudioRoute()
                        session.voice?.activity.startIfNeeded()
                        Task { await session.retry() }
                    }
                }
        }
    }
}
