import Foundation
import Observation
import os

/// The app's session: the sign-in form, and once signed in, the Rust core's
/// `Client` with a copy of its state for SwiftUI.
///
/// It saves the server URL and tokens in the Keychain after login, after
/// every connect outcome, and after every change, since refresh tokens work
/// once. At launch it resumes from them without asking for a password.
@MainActor
@Observable
final class SessionModel {
    enum Phase: Equatable {
        /// The sign-in form. `errorMessage` says why the last session ended.
        case signedOut
        /// Connecting with the saved session.
        case resuming
        /// The saved session could not connect, for the given reason. It is
        /// still saved, so the user can retry or sign out.
        case offline(String)
        case signedIn
    }

    // The sign-in form.
    var serverURL: String {
        didSet {
            if serverURL != oldValue {
                challengeToken = nil
                password = ""
                joinPassword = ""
                invite = ""
                code = ""
            }
        }
    }
    var identity = "" {
        didSet { if identity != oldValue { challengeToken = nil } }
    }
    var password = ""
    var invite = ""
    var joinPassword = ""
    var code = ""
    var useRecoveryCode = false
    /// Set while the form asks for a 2FA code.
    private(set) var challengeToken: String?
    /// The details of the server at `infoURL`.
    private(set) var serverInfo: ServerInfo?
    private(set) var infoURL: String?

    private(set) var phase = Phase.signedOut
    private(set) var busy = false
    var errorMessage: String?

    /// The latest snapshot of the signed-in session.
    private(set) var state: ClientState?
    private(set) var directory = MemberDirectory([])
    private(set) var status = ConnectionStatus.connected {
        didSet { if status != oldValue { updateReconnectWarning() } }
    }
    private(set) var showsReconnectWarning = false
    private let reconnectDelay = ReconnectDelay()
    @ObservationIgnored var backgrounded = false {
        didSet { if backgrounded != oldValue { updateReconnectWarning() } }
    }
    /// The voice call of the signed-in session.
    private(set) var voice: VoiceModel?
    /// A refresh can also happen during an upload, without reconnecting.
    private(set) var alertRevision = 0
    @ObservationIgnored private var generation: UInt64 = 0

    @ObservationIgnored private(set) var client: Client?
    @ObservationIgnored private var drafts: [ChatDestination: ChatDraft] = [:]
    /// The chat on screen, if any.
    @ObservationIgnored private weak var chat: ChatModel?
    /// The server `client` is connected to.
    @ObservationIgnored private(set) var clientURL = ""
    @ObservationIgnored private var saved: SavedSession?
    @ObservationIgnored private let store: KeychainStore
    @ObservationIgnored private let log = Logger(subsystem: "nz.ripcord", category: "session")

    init(store: KeychainStore = .app) {
        self.store = store
        let environment = ProcessInfo.processInfo.environment
        let last = UserDefaults.standard.string(forKey: "serverURL")
        serverURL = last.flatMap(Self.normalized) ?? Self.initialServer ?? last ?? ""
        #if DEBUG
            // The UI tests start from a known server and no saved session.
            if let url = environment["RIPCORD_SERVER_URL"] { serverURL = url }
            if environment["RIPCORD_RESET_SESSION"] == "1" { try? store.clear() }
            // Makes the next resume refresh, as after the access token expires.
            if environment["RIPCORD_STALE_ACCESS_TOKEN"] == "1", var stale = try? store.load() {
                stale.token = "refused-access-token"
                try? store.save(stale)
            }
        #endif
    }

    /// Whether the form needs the server's join password.
    var needsJoinPassword: Bool {
        serverInfo?.hasPassword == true && infoURL == Self.normalized(serverURL)
    }

    // Match Rust's chars().count(), including combining marks.
    static func validNewPassword(_ password: String) -> Bool {
        (8...128).contains(password.unicodeScalars.count)
    }

    /// The server's details for the URL in the form, for its name and whether
    /// it has a join password.
    func loadServerInfo() async {
        guard let url = Self.normalized(serverURL) else { return }
        guard infoURL != url else { return }
        guard let info = try? await Auth(baseUrl: url).info(),
            Self.normalized(serverURL) == url
        else { return }
        serverInfo = info
        infoURL = url
    }

    /// Connects with the saved session, if there is one.
    func resume() async {
        guard phase == .signedOut, let saved = loadSaved() else { return }
        // Do not spend the old tokens, even if Preview supplies a new address.
        guard let url = Self.normalized(saved.serverURL) else {
            serverURL = Self.initialServer ?? saved.serverURL
            errorMessage = Self.addressError
            return
        }
        serverURL = url
        phase = .resuming
        await connect(Auth(baseUrl: url), tokens: saved.tokens)
    }

    /// Tries the saved session again after it could not connect: when the
    /// user asks, when the app becomes active, and once by itself shortly
    /// after the server could not be reached.
    func retry() async {
        await retry(followingUp: true)
    }

    private func retry(followingUp: Bool) async {
        guard case .offline = phase, !busy, let saved else { return }
        busy = true
        defer { busy = false }
        phase = .resuming
        await connect(
            Auth(baseUrl: saved.serverURL), tokens: saved.tokens, followingUp: followingUp)
    }

    /// Logs in, or verifies the 2FA code once the server asked for one, then
    /// connects.
    func signIn(mode: LoginMode, displayName: String? = nil) async {
        guard !busy else { return }
        guard let url = Self.normalized(serverURL) else {
            errorMessage = Self.addressError
            return
        }
        busy = true
        defer { busy = false }
        errorMessage = nil
        let auth = Auth(baseUrl: url)
        let tokens: Tokens
        do {
            if let challengeToken {
                tokens = try await auth.verify2fa(
                    request: Verify2faRequest(
                        challengeToken: challengeToken,
                        code: code.trimmingCharacters(in: .whitespaces),
                        isRecoveryCode: useRecoveryCode))
            } else {
                await loadServerInfo()
                guard Self.normalized(serverURL) == url else { return }
                guard infoURL == url, let serverInfo else {
                    errorMessage = "Couldn’t load the server details. Check the address and try again."
                    return
                }
                if needsJoinPassword && joinPassword.isEmpty {
                    errorMessage = "This server needs its join password."
                    return
                }
                let choice = serverInfo.separateRegistration ? mode : nil
                let invitation = invite.trimmingCharacters(in: .whitespacesAndNewlines)
                if choice == .register && invitation.hasPrefix("rc-owner-") {
                    errorMessage = "Use the desktop app to create an Owner account."
                    return
                }
                let request = LoginRequest(
                    identity: identity.trimmingCharacters(in: .whitespacesAndNewlines),
                    password: password,
                    invite: choice == .signIn || invitation.isEmpty ? nil : invitation,
                    serverPassword: needsJoinPassword ? joinPassword : nil,
                    mode: choice,
                    displayName: choice == .register && serverInfo.registrationName ? displayName : nil)
                switch try await auth.login(request: request) {
                case .twoFactorRequired(let challengeToken):
                    self.challengeToken = challengeToken
                    password = ""
                    return
                case .ok(let fresh):
                    tokens = fresh
                }
            }
        } catch {
            errorMessage = Self.message(for: error)
            return
        }
        password = ""
        code = ""
        joinPassword = ""
        invite = ""
        challengeToken = nil
        UserDefaults.standard.set(url, forKey: "serverURL")
        save(SavedSession(serverURL: url, tokens: tokens))
        await connect(auth, tokens: tokens)
    }

    /// Leaves the 2FA step for the identity and password step.
    func startOver() {
        challengeToken = nil
        code = ""
        errorMessage = nil
    }

    /// Changes the password, which is all a session can do while
    /// `me.mustChangePassword` is set. The core then reconnects for the full
    /// state, and the change notification saves the renewed tokens.
    func changePassword(current: String, new: String) async -> Bool {
        guard let client, !busy else { return false }
        busy = true
        defer { busy = false }
        errorMessage = nil
        do {
            try await client.changePassword(current: current, new: new)
            voice?.close()
            return true
        } catch {
            errorMessage = Self.message(for: error)
            return false
        }
    }

    /// Keep the local session on failure so the member can retry revocation.
    func signOutEverywhere() async {
        guard let client, !busy else { return }
        busy = true
        defer { busy = false }
        errorMessage = nil
        do {
            try await client.signOutEverywhere()
            if self.client === client { end(reason: nil) }
        } catch {
            if self.client === client { errorMessage = Self.message(for: error) }
        }
    }

    /// Leaves voice (waiting at most a second), closes the client, forgets
    /// the saved session, and shows sign-in, then revokes the session on the
    /// server in the background. The
    /// revocation is best effort, so an unreachable server cannot hold up
    /// signing out.
    func signOut() async {
        guard !busy else { return }
        // Others would see the voice seat for its grace period otherwise.
        if let voice {
            busy = true
            await voice.leaveForSignOut()
            busy = false
            guard self.voice === voice else { return }
        }
        // Closing freezes the client's tokens, so a refresh cannot replace
        // the pair this revokes.
        client?.close()
        let url = client == nil ? saved?.serverURL : Optional(clientURL)
        let tokens = client?.tokens() ?? saved?.tokens
        end(reason: nil)
        if let url, let tokens {
            Task.detached {
                try? await Auth(baseUrl: url).logout(refreshToken: tokens.refreshToken)
            }
        }
    }

    /// Connects, and when the server cannot be reached, retries once after a
    /// short wait if `followingUp`.
    private func connect(_ auth: Auth, tokens: Tokens, followingUp: Bool = true) async {
        switch await auth.connect(tokens: tokens, listener: ChangeForwarder(self)) {
        case .connected(let client):
            self.client = client
            clientURL = auth.baseUrl()
            phase = .signedIn
            refresh()
            if let me = state?.me {
                InteractionSounds.warmJoin()
                voice = VoiceModel(client: client, serverURL: clientURL, myId: me.id)
            }
        case .failed(let error, let tokens):
            if case .Closed(let code, _) = error, code == 4001 || code == 4003 {
                end(reason: Self.message(for: error))
            } else {
                save(SavedSession(serverURL: auth.baseUrl(), tokens: tokens))
                phase = .offline(Self.message(for: error))
                if case .Network = error, followingUp {
                    Task { [weak self] in
                        try? await Task.sleep(for: .seconds(3))
                        await self?.retry(followingUp: false)
                    }
                }
            }
        }
    }

    /// Reopen with fresh history, but keep the same composer. The first
    /// direct.updated event also takes this path to load the pair's history.
    func openChat(_ destination: ChatDestination) -> ChatModel? {
        guard let client, let state, let room = destination.room(in: state, directory: directory) else { return nil }
        client.openedChat(channelId: room.id)
        let draft = drafts[destination] ?? ChatDraft()
        drafts[destination] = draft
        let chat = ChatModel(destination: destination, channelId: room.id, draft: draft, client: client)
        self.chat = chat
        return chat
    }

    func closeChat(_ closing: ChatModel?) {
        if chat === closing { chat = nil }
    }

    /// Whether the signed-in user has `permission` in a channel, such as
    /// `.sendMessages`, `.reactToMessages`, or `.uploadFiles`.
    func can(_ permission: Permission, in channelId: Int64?) -> Bool {
        // Reading `state` makes views that ask update when it changes.
        guard state != nil, let client, let channelId else { return false }
        return client.hasChannelPermission(channelId: channelId, permission: permission)
    }

    /// Where to load a stored file, such as an avatar, from.
    func url(of file: FileRef) -> URL? {
        url(path: filePath(file: file))
    }

    func url(path: String) -> URL? {
        guard path.hasPrefix("/") else { return nil }
        return URL(string: clientURL + path)
    }

    /// Give the core time for its first retries, starting on return if iOS
    /// suspended the socket. Only the warning and its sound wait.
    private func updateReconnectWarning() {
        guard status == .reconnecting else {
            reconnectDelay.reset()
            showsReconnectWarning = false
            return
        }
        // Audio keeps an active call running even with the screen locked.
        if backgrounded && voice?.channelId == nil {
            reconnectDelay.reset()
            return
        }
        guard !showsReconnectWarning else { return }
        reconnectDelay.start { [weak self] in
            guard let self, client?.status() == .reconnecting else { return }
            showsReconnectWarning = true
            InteractionSounds.play(.disconnect)
        }
    }

    /// Reads the client again after a change notification.
    fileprivate func refresh() {
        guard let client else { return }
        let sounds = client.takeSounds(channel: voice?.channelId)
        for sound in sounds where sound != .disconnect {
            InteractionSounds.play(sound)
        }
        let status = client.status()
        if case .stopped(let code, let reason) = status {
            // A refused retry stops without queuing another disconnect.
            if sounds.contains(.disconnect) || (self.status == .reconnecting && !showsReconnectWarning) {
                InteractionSounds.play(.disconnect)
            }
            if let me = state?.me { identity = me.identity }
            end(reason: Self.message(for: RipcordError.Closed(code: code, reason: reason)))
            return
        }
        self.status = status
        let snapshot = client.state()
        if snapshot.members != state?.members { directory = MemberDirectory(snapshot.members) }
        drafts = drafts.filter { destination, _ in destination.room(in: snapshot, directory: directory) != nil }
        if let chat, drafts[chat.destination] == nil { self.chat = nil }
        state = snapshot
        let current = SavedSession(serverURL: clientURL, tokens: client.tokens())
        if status == .connected, generation != client.generation() || saved?.refreshToken != current.refreshToken {
            generation = client.generation()
            alertRevision += 1
        }
        save(current)
        // A reconnect takes the voice seat back.
        voice?.connectionChanged(status, state: snapshot)
        // The server does not replay the events missed while reconnecting.
        if let chat, chat.generation != client.generation() {
            Task { await chat.reload() }
        }
    }

    /// Hands a message event to the open chat. After missed events, it
    /// reloads instead.
    fileprivate func apply(_ event: MessageEvent) {
        guard let chat else { return }
        if case .lagged = event {
            Task { await chat.reload() }
        } else {
            chat.apply(event, myId: state?.me.id)
        }
    }

    /// Closes the client, forgets the saved session, and shows sign-in with
    /// `reason`.
    private func end(reason: String?) {
        voice?.close()
        voice = nil
        client?.close()
        client = nil
        chat = nil
        drafts = [:]
        state = nil
        directory = MemberDirectory([])
        status = .connected
        saved = nil
        do {
            try store.clear()
        } catch {
            log.error("clearing the saved session failed: \((error as NSError).code)")
        }
        phase = .signedOut
        errorMessage = reason
    }

    private func loadSaved() -> SavedSession? {
        do {
            saved = try store.load()
        } catch {
            log.error("reading the saved session failed: \((error as NSError).code)")
            try? store.clear()
        }
        return saved
    }

    /// Saves `session` unless it is already saved, since change notifications
    /// mostly carry the same tokens.
    private func save(_ session: SavedSession) {
        guard session != saved else { return }
        do {
            try store.save(session)
            saved = session
        } catch {
            log.error("saving the session failed: \((error as NSError).code)")
        }
    }

    private static let addressError = "Enter the server’s HTTPS address without a path. Ask the operator for the new address if you used HTTP."

    private static var initialServer: String? {
        (Bundle.main.object(forInfoDictionaryKey: "RipcordInitialServer") as? String).flatMap(normalized)
    }

    nonisolated static func normalized(_ text: String) -> String? {
        serverOrigin(address: text)
    }

    /// What to tell the user about a failed call.
    nonisolated static func message(for error: any Error) -> String {
        guard let error = error as? RipcordError else { return error.localizedDescription }
        switch error {
        case .Api(.rateLimited, _, _, let retryAfterMs?):
            return "Too many attempts. Try again in \(max(1, (retryAfterMs + 999) / 1000)) s."
        case .Api(_, let message, _, _):
            return message
        case .Closed(4000?, let reason):
            return reason.isEmpty ? "You were removed from the server." : reason
        case .Closed(4001?, let reason):
            return reason.isEmpty ? "You are banned from this server." : "You are banned: \(reason)"
        case .Closed(4003?, _):
            return "Your session expired. Sign in again."
        case .Closed:
            return "The server closed the connection. Try again."
        case .Network:
            return "Couldn’t connect securely. Check the address, connection and server certificate."
        case .Protocol(let message) where message == "Use the final HTTPS server address instead of a redirect.":
            return message
        case .Protocol:
            return "This server runs a version of Ripcord this app doesn't support."
        }
    }
}

/// Forwards the core's change notifications and message events to the model
/// on the main queue, which keeps message events in order. The core holds
/// this until the client closes, so it holds the model weakly: the model owns
/// the client, and a strong reference would keep both alive.
private final class ChangeForwarder: ChangeListener {
    private weak let model: SessionModel?
    /// Set while a refresh is queued, so a burst of changes copies the state
    /// once.
    private let pending = OSAllocatedUnfairLock(initialState: false)

    init(_ model: SessionModel) {
        self.model = model
    }

    func changed() {
        let queued = pending.withLock { pending in
            defer { pending = true }
            return pending
        }
        guard !queued else { return }
        DispatchQueue.main.async { [model, pending] in
            // Cleared first: a change that lands during the refresh queues
            // another one.
            pending.withLock { $0 = false }
            MainActor.assumeIsolated { model?.refresh() }
        }
    }

    func message(event: MessageEvent) {
        DispatchQueue.main.async { [model] in
            MainActor.assumeIsolated { model?.apply(event) }
        }
    }
}
