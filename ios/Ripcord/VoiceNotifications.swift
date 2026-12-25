import SwiftUI
@preconcurrency import UserNotifications

/// The installation ID survives token rotation. The server keeps a separate
/// selection for each signed-in account, never the phone's APNs token in defaults.
@MainActor
final class VoiceNotifications: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate, ObservableObject {
    struct Destination: Equatable, Sendable {
        let server: String
        let user: Int64
        let channel: Int64

        init?(_ payload: [AnyHashable: Any]) {
            guard payload["kind"] as? String == "voice-activity",
                  let server = payload["serverId"] as? String, let user = payload["userId"] as? Int64,
                  let channel = payload["channelId"] as? Int64 else { return nil }
            self.server = server
            self.user = user
            self.channel = channel
        }
    }

    static var available: Bool {
        #if targetEnvironment(simulator)
            #if DEBUG
                return ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_ALERTS"] != nil
            #else
                return false
            #endif
        #else
            return Bundle.main.object(forInfoDictionaryKey: "RipcordVoiceAlerts") as? Bool == true
                && ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] == nil
                && ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_ALERTS"] == nil
        #endif
    }

    @Published private(set) var destination: Destination?
    @Published private(set) var settings: VoiceAlertSettings?
    @Published private(set) var working = false
    @Published private(set) var denied = false
    @Published private(set) var failure: String?
    private weak var session: SessionModel?
    private var registration: CheckedContinuation<String?, Never>?
    private var token: String?
    private var reloadPending = false
    private lazy var deviceId: String = {
        let key = "voiceAlertInstallation"
        if let saved = UserDefaults.standard.string(forKey: key) { return saved }
        let id = UUID().uuidString.lowercased()
        UserDefaults.standard.set(id, forKey: key)
        return id
    }()

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        if Self.available { UNUserNotificationCenter.current().delegate = self }
        #if DEBUG && targetEnvironment(simulator)
            if let tap = ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_ALERT_TAP"],
               let payload = try? JSONSerialization.jsonObject(with: Data(tap.utf8)) as? [String: Any] {
                receive(Destination(payload)) {}
            }
        #endif
        return true
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter,
                                             didReceive response: UNNotificationResponse,
                                             withCompletionHandler completionHandler: @escaping @Sendable () -> Void) {
        let tap = response.actionIdentifier == UNNotificationDefaultActionIdentifier
            ? Destination(response.notification.request.content.userInfo) : nil
        receive(tap, completion: completionHandler)
    }

    // The delegate can run on any queue. Only pass the parsed IDs to the main
    // actor, and finish even ignored actions without waiting for the network.
    nonisolated func receive(_ tap: Destination?, completion: @escaping @Sendable () -> Void) {
        Task { @MainActor in
            if let tap { destination = tap }
            completion()
        }
    }

    func consumeTap(_ session: SessionModel,
                    lookup: @MainActor (Client, String) async throws -> VoiceAlertSettings = {
                        try await $0.voiceAlerts(deviceId: $1)
                    }) async -> Int64? {
        guard let tap = destination, session.status == .connected, let client = session.client else { return nil }
        guard tap.server == session.state?.server.id, tap.user == session.state?.me.id else {
            destination = nil
            return nil
        }
        let revision = session.alertRevision
        // A dead socket can fail pending requests before Swift sees reconnecting.
        // Keep the tap for the next alertRevision until we get a current answer.
        guard let latest = try? await lookup(client, deviceId),
              !Task.isCancelled, destination == tap, session.client === client,
              session.alertRevision == revision, session.status == .connected else { return nil }
        destination = nil
        guard latest.enabled, latest.channelIds.contains(tap.channel),
              latest.eligibleChannelIds.contains(tap.channel), session.can(.joinVoiceChannels, in: tap.channel),
              session.state?.channels.contains(where: { $0.id == tap.channel && $0.kind == .voice }) == true
        else { return nil }
        return tap.channel
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken data: Data) {
        let fresh = data.map { String(format: "%02x", $0) }.joined()
        let changed = token != fresh
        token = fresh
        if let registration {
            self.registration = nil
            registration.resume(returning: fresh)
        } else if changed, let session, working || settings?.channelIds.isEmpty == false {
            // iOS may rotate the token outside a registration request.
            reload(session)
        }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        cancelRegistration()
    }

    private func cancelRegistration() {
        registration?.resume(returning: nil)
        registration = nil
    }

    private func register() async -> String? {
        #if targetEnvironment(simulator)
            return ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_ALERTS"]
        #else
            let timeout = Task {
                try await Task.sleep(for: .seconds(8))
                cancelRegistration()
            }
            defer { timeout.cancel() }
            return await withCheckedContinuation { continuation in
                registration = continuation
                UIApplication.shared.registerForRemoteNotifications()
            }
        #endif
    }

    private func authorization(prompt: Bool, client: Client) async throws -> UNAuthorizationStatus {
        #if targetEnvironment(simulator)
            if ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_ALERTS"] == "deny" {
                return prompt || denied ? .denied : .notDetermined
            }
            return .authorized
        #else
            let center = UNUserNotificationCenter.current()
            let status = await center.notificationSettings().authorizationStatus
            guard prompt, status == .notDetermined, session?.client === client else { return status }
            _ = try await center.requestAuthorization(options: [.alert, .sound])
            return await center.notificationSettings().authorizationStatus
        #endif
    }

    func reset() {
        guard Self.available else { return }
        session = nil
        working = false
        reloadPending = false
        destination = nil
        settings = nil
        failure = nil
        denied = false
        cancelRegistration()
        unregister()
    }

    private func unregister() {
        token = nil
        #if !targetEnvironment(simulator)
            // Local sign-out must also work while the server is unreachable.
            UIApplication.shared.unregisterForRemoteNotifications()
            UNUserNotificationCenter.current().removeAllDeliveredNotifications()
        #endif
    }

    func reload(_ session: SessionModel) {
        if working { reloadPending = true; return }
        update(session, selection: nil)
    }

    /// Only a non-empty explicit selection may prompt. Serialize renewal with
    /// edits so a foreground event cannot undo a just-confirmed opt-out.
    func update(_ session: SessionModel, selection: Set<Int64>?) {
        guard Self.available, !working, session.status == .connected, let client = session.client else { return }
        self.session = session
        working = true
        failure = nil
        Task {
            defer {
                if session.client === client {
                    working = false
                    if reloadPending {
                        reloadPending = false
                        reload(session)
                    }
                }
            }
            do {
                if selection == nil {
                    let loaded = try await client.voiceAlerts(deviceId: deviceId)
                    guard session.client === client else { return }
                    settings = loaded
                }
                guard session.client === client, let settings else { return }
                var ids = selection ?? Set(settings.channelIds).intersection(settings.eligibleChannelIds)
                var address = ""
                if selection?.isEmpty != true {
                    let status = try await authorization(prompt: selection != nil && settings.enabled, client: client)
                    guard session.client === client else { return }
                    denied = status == .denied
                    if denied {
                        unregister()
                        guard !settings.channelIds.isEmpty else { return }
                        ids = []
                    } else {
                        guard settings.enabled, !ids.isEmpty, status == .authorized || status == .provisional else { return }
                        let fresh = await register()
                        guard session.client === client else { return }
                        guard let fresh else {
                            failure = "Couldn’t register this device for notifications. Try again."
                            return
                        }
                        address = fresh
                    }
                }
                try await client.setVoiceAlerts(deviceId: deviceId, channelIds: ids.sorted(), deviceToken: address)
                guard session.client === client else { return }
                self.settings?.channelIds = ids.sorted()
                if ids.isEmpty { unregister() }
            } catch {
                guard session.client === client else { return }
                failure = settings == nil ? "Couldn’t load voice alerts. Check that the server supports them."
                    : "Couldn’t update voice alerts. Check your connection and channel access."
            }
        }
    }
}
