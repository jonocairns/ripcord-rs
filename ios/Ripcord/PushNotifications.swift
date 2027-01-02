import SwiftUI
@preconcurrency import UserNotifications

/// The installation ID survives token rotation. The server keeps a separate
/// selection for each signed-in account, never the phone's APNs token in defaults.
@MainActor
final class PushNotifications: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate, ObservableObject {
    struct Destination: Equatable, Sendable {
        enum Kind: String {
            case voice = "voice-activity", direct = "direct-message", message = "channel-message", mention
        }

        let kind: Kind
        let server: String
        let user: Int64
        let channel: Int64

        init?(_ payload: [AnyHashable: Any]) {
            func id(_ key: String) -> Int64? {
                guard let number = payload[key] as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() else { return nil }
                return number as? Int64
            }
            guard let raw = payload["kind"] as? String, let kind = Kind(rawValue: raw),
                  let server = payload["serverId"] as? String, !server.isEmpty,
                  let user = id("userId"), user > 0, let channel = id("channelId"),
                  kind == .direct ? channel < 0 : channel > 0 else { return nil }
            // Both the conversation and message IDs of a DM are negative.
            if kind != .voice {
                guard let message = id("messageId"), kind == .direct ? message < 0 : message > 0 else { return nil }
            }
            self.kind = kind
            self.server = server
            self.user = user
            self.channel = channel
        }

        // The first push for a new DM can beat direct.updated on the socket.
        // Give it a moment, but never assume membership from the push alone.
        @MainActor func waitForDirect(in session: SessionModel) async {
            guard kind == .direct else { return }
            for _ in 0..<20 {
                guard let state = session.state, state.server.id == server, state.me.id == user,
                      state.supportsDirects, !state.directs.contains(where: { $0.id == channel }),
                      !Task.isCancelled else { return }
                try? await Task.sleep(for: .milliseconds(50))
            }
        }

        @MainActor func route(in session: SessionModel, settings: PushSettings) -> ChatDestination? {
            guard let state = session.state, !state.me.mustChangePassword,
                  state.server.id == server, state.me.id == user, settings.enabled,
                  let preferences = settings.preferences else { return nil }
            switch kind {
            case .direct:
                guard preferences.directMessages, state.supportsDirects,
                      let direct = state.directs.first(where: { $0.id == channel }), direct.memberIds.contains(user)
                else { return nil }
                if direct.kind == .groupDirect { return .group(channel) }
                guard direct.kind == .direct, let peer = direct.memberIds.first(where: { $0 != user }),
                      session.directory.byId[peer]?.banned == false, !state.blockedUserIds.contains(peer)
                else { return nil }
                return .peer(peer)
            case .voice:
                guard preferences.voiceChannelIds.contains(channel), settings.eligibleVoiceChannelIds.contains(channel),
                      state.channels.contains(where: { $0.id == channel && $0.kind == .voice }),
                      session.can(.joinVoiceChannels, in: channel) else { return nil }
            case .mention, .message:
                let mode = preferences.textOverrides.first { $0.channelId == channel }?.mode ?? preferences.defaultText
                // The live channel list tracks access changes between settings reads.
                guard mode == .all || (mode == .mentions && kind == .mention),
                      state.channels.contains(where: { $0.id == channel && $0.kind == .text }) else { return nil }
            }
            return .channel(channel)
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
    @Published private(set) var settings: PushSettings?
    @Published private(set) var working = false
    @Published private(set) var denied = false
    @Published private(set) var needsPermission = false
    @Published private(set) var failure: String?
    var visibleRoom: ChatDestination?
    private weak var session: SessionModel?
    private var signedOut = false
    private var registration: CheckedContinuation<String?, Never>?
    private var token: String?
    private var renewedRevision: Int?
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
                                             willPresent notification: UNNotification,
                                             withCompletionHandler completionHandler: @escaping @Sendable (UNNotificationPresentationOptions) -> Void) {
        let alert = Destination(notification.request.content.userInfo)
        Task { @MainActor in
            guard let alert, let session else { return completionHandler([]) }
            await alert.waitForDirect(in: session)
            guard self.session === session, let settings, !denied, !needsPermission else { return completionHandler([]) }
            completionHandler(presentation(for: alert, in: session, settings: settings))
        }
    }

    func presentation(for alert: Destination, in session: SessionModel, settings: PushSettings) -> UNNotificationPresentationOptions {
        guard let room = alert.route(in: session, settings: settings), room != visibleRoom else { return [] }
        // The live message event already plays the app's message cue.
        let sound = InteractionSounds.enabled && (alert.kind == .voice || session.status == .reconnecting)
        return sound ? [.banner, .list, .sound] : [.banner, .list]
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
            if let tap, !signedOut { destination = tap }
            completion()
        }
    }

    func consumeTap(_ session: SessionModel,
                    lookup: @MainActor (Client, String) async throws -> PushSettings = {
                        try await $0.pushSettings(deviceId: $1)
                    }) async -> ChatDestination? {
        guard let tap = destination, session.status == .connected, let client = session.client else { return nil }
        guard tap.server == session.state?.server.id, tap.user == session.state?.me.id,
              !UserDefaults.standard.bool(forKey: "pushOff.\(tap.server).\(tap.user)") else {
            destination = nil
            return nil
        }
        let revision = session.alertRevision
        await tap.waitForDirect(in: session)
        guard !Task.isCancelled, destination == tap, session.client === client else { return nil }
        // A dead socket can fail pending requests before Swift sees reconnecting.
        // Keep the tap for the next alertRevision until we get a current answer.
        guard let latest = try? await lookup(client, deviceId),
              let status = try? await authorization(prompt: false, client: client),
              !Task.isCancelled, destination == tap, session.client === client,
              session.alertRevision == revision, session.status == .connected else { return nil }
        destination = nil
        guard status == .authorized || status == .provisional else { return nil }
        if tap.kind == .message || tap.kind == .mention {
            guard latest.eligibleTextChannelIds.contains(tap.channel) else { return nil }
        }
        return tap.route(in: session, settings: latest)
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken data: Data) {
        let fresh = data.map { String(format: "%02x", $0) }.joined()
        let changed = token != fresh
        token = fresh
        if let registration {
            self.registration = nil
            registration.resume(returning: fresh)
        } else if changed, let session, working || settings?.preferences != nil {
            // iOS may rotate the token outside a registration request.
            renewedRevision = nil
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
            token = ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_ALERTS"]
            return token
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
            if ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_ALERTS"] == "revoked" { return .denied }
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
        signedOut = true
        visibleRoom = nil
        working = false
        reloadPending = false
        destination = nil
        settings = nil
        failure = nil
        denied = false
        needsPermission = false
        cancelRegistration()
        unregister()
    }

    private func unregister() {
        token = nil
        renewedRevision = nil
        #if !targetEnvironment(simulator)
            // Local sign-out must also work while the server is unreachable.
            UIApplication.shared.unregisterForRemoteNotifications()
            UNUserNotificationCenter.current().removeAllDeliveredNotifications()
        #endif
    }

    func reload(_ session: SessionModel) {
        if working { reloadPending = true; return }
        update(session, edit: nil)
    }

    /// Only explicit enablement may prompt. Serialize renewal with
    /// edits so a foreground event cannot undo a just-confirmed opt-out.
    func update(_ session: SessionModel, edit: ((inout PushPreferences?) -> Void)?) {
        guard Self.available, !working, session.status == .connected, let client = session.client,
              let state = session.state, !state.me.mustChangePassword else { return }
        self.session = session
        signedOut = false
        working = true
        failure = nil
        let revision = session.alertRevision
        let offKey = "pushOff.\(state.server.id).\(state.me.id)"
        let previous = settings?.preferences
        var selection = previous
        edit?(&selection)
        if edit != nil { destination = nil }
        // Remember an unacknowledged removal across relaunch and reconnect.
        // A failed write must never let a subsequent refresh re-register us.
        if edit != nil && selection == nil {
            UserDefaults.standard.set(true, forKey: offKey)
            settings?.preferences = nil
            destination = nil
            unregister()
        }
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
                if edit == nil {
                    var loaded = try await client.pushSettings(deviceId: deviceId)
                    guard session.client === client else { return }
                    if UserDefaults.standard.bool(forKey: offKey) { loaded.preferences = nil }
                    selection = loaded.preferences
                    settings = loaded
                }
                guard session.client === client, let settings else { return }
                if UserDefaults.standard.bool(forKey: offKey) {
                    try await client.setPushSettings(deviceId: deviceId, preferences: nil, deviceToken: "")
                    guard session.client === client else { return }
                    UserDefaults.standard.removeObject(forKey: offKey)
                    return
                }
                let status = try await authorization(prompt: edit != nil && (settings.preferences == nil || needsPermission), client: client)
                guard session.client === client else { return }
                denied = status == .denied
                needsPermission = status == .notDetermined
                guard status == .authorized || status == .provisional else {
                    // iOS permission can be restored independently of our opt-out.
                    destination = nil
                    if settings.preferences != nil { unregister() }
                    return
                }
                guard settings.enabled, var preferences = selection else { return }
                preferences.voiceChannelIds.removeAll { !settings.eligibleVoiceChannelIds.contains($0) }
                preferences.textOverrides.removeAll { !settings.eligibleTextChannelIds.contains($0.channelId) }
                // Reading settings or foregrounding the same session should
                // not spend the server's write budget on an unchanged route.
                if edit == nil, renewedRevision == revision, preferences == previous, preferences == selection { return }
                renewedRevision = nil
                let fresh = await register()
                guard session.client === client else { return }
                guard let fresh else {
                    failure = "Couldn’t register this device for notifications. Try again."
                    return
                }
                try await client.setPushSettings(deviceId: deviceId, preferences: preferences, deviceToken: fresh)
                guard session.client === client else { return }
                self.settings?.preferences = preferences
                if token == fresh { renewedRevision = revision }
            } catch {
                guard session.client === client else { return }
                if UserDefaults.standard.bool(forKey: offKey) {
                    failure = "Notifications are off here. Try again to remove this device from the server."
                } else {
                    failure = settings == nil ? "Couldn’t load notifications. Check that the server supports them."
                        : "Couldn’t update notifications. Check your connection and channel access."
                }
            }
        }
    }
}
