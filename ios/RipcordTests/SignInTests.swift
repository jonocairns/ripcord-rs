import AVFoundation
import XCTest

@testable import Ripcord

/// Signs in through the Rust core against the live server that
/// rust/scripts/e2e-ios.sh starts and names in `RIPCORD_SERVER_URL`.
final class SignInTests: XCTestCase {
    func testOnlyPublicUsernamesSuggestADisplayName() {
        XCTAssertEqual(suggestedDisplayName(identity: "021-555-0199"), "RipcordUser")
        XCTAssertEqual(suggestedDisplayName(identity: "Tess"), "Tess")
        XCTAssertEqual(suggestedDisplayName(identity: "Tess@example.org"), "RipcordUser")
    }

    @MainActor
    func testRegistrationAndLegacyCaseCollisions() async throws {
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        session.serverURL = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_SERVER_URL"])
        let identity = "Tess\(UUID().uuidString.prefix(8))"
        let password = "\(identity)-password"
        session.identity = identity
        session.password = password
        await session.signIn(mode: .register, displayName: "River Song")
        let id = try XCTUnwrap(session.state?.me.id, session.errorMessage ?? "Registration failed")
        await session.signOut()

        session.identity = identity.uppercased()
        session.password = password
        await session.signIn(mode: .register)
        XCTAssertEqual(session.phase, .signedOut)
        await session.signIn(mode: .signIn)
        let state = try XCTUnwrap(session.state, session.errorMessage ?? "Sign-in failed")
        XCTAssertEqual(state.me.id, id)
        XCTAssertEqual(state.me.identity, identity)
        XCTAssertEqual(state.members.first { $0.id == id }?.name, "River Song")
        await session.signOut()

        session.identity = "\(identity)@example.org"
        session.password = password
        await session.signIn(mode: .register)
        let privateState = try XCTUnwrap(session.state)
        XCTAssertEqual(privateState.members.first { $0.id == privateState.me.id }?.name, "RipcordUser")
        await session.signOut()

        for (login, password) in [("ALEX", "Alex-password"), ("Alex", "alex-password")] {
            session.identity = login
            session.password = password
            await session.signIn(mode: .signIn)
            XCTAssertEqual(session.phase, .signedOut)
            XCTAssertNotNil(session.errorMessage)
        }
        for (login, name) in [("Alex", "River"), ("alex", "Brook")] {
            session.identity = login
            session.password = "\(login)-password"
            await session.signIn(mode: .signIn)
            let state = try XCTUnwrap(session.state, session.errorMessage ?? "Legacy sign-in failed")
            XCTAssertEqual(state.me.identity, login)
            XCTAssertEqual(state.members.first { $0.id == state.me.id }?.name, name)
            await session.signOut()
        }
    }

    func testSignInConnectAndHearANewMember() async throws {
        let url = try XCTUnwrap(
            ProcessInfo.processInfo.environment["RIPCORD_SERVER_URL"],
            "run through rust/scripts/e2e-ios.sh, which passes the server URL")
        let auth = Auth(baseUrl: url)
        let run = UUID().uuidString.prefix(8).lowercased()

        do {
            _ = try await auth.login(request: LoginRequest(identity: "ios-a-\(run)", password: "x"))
            XCTFail("a three-letter password registered")
        } catch RipcordError.Api(let code, _, _, _) {
            XCTAssertEqual(code, .badRequest)
        }

        let tokens = try await signIn(auth, "ios-a-\(run)")
        let changes = Changes()
        guard case .connected(let client) = await auth.connect(tokens: tokens, listener: changes)
        else { return XCTFail("connect failed") }
        XCTAssertEqual(client.status(), .connected)

        let state = client.state()
        XCTAssertEqual(state.server.name, "Weekend Warriors United")
        XCTAssertEqual(state.me.identity, "ios-a-\(run)")
        // The seeded channels, then the fixture's: a member sees the
        // read-only #announcements but not the private #moderators.
        XCTAssertEqual(
            state.channels.map(\.name),
            [
                "General Text", "General Voice", "General Text 2", "General Voice 2", "announcements",
                "history", "stage", "gallery", "network-and-infrastructure",
            ])
        XCTAssertTrue(client.hasChannelPermission(channelId: state.channels[0].id, permission: .sendMessages))
        XCTAssertFalse(client.hasPermission(permission: .manageChannels))

        let before = Set(state.members.map(\.id))
        let second = try await signIn(auth, "ios-b-\(run)")
        try await changes.wait(timeout: .seconds(10)) {
            client.state().members.contains { !before.contains($0.id) }
        }
        let added = client.state().members.filter { !before.contains($0.id) }
        XCTAssertEqual(added.count, 1)

        // A refused access token makes connect refresh, and the listener hears
        // about it. The user is already online, so nothing else would wake it.
        let refreshedChanges = Changes()
        guard case .connected(let refreshed) = await auth.connect(
            tokens: Tokens(token: "not-a-token", refreshToken: tokens.refreshToken),
            listener: refreshedChanges)
        else { return XCTFail("connect with a refused access token failed") }
        try await refreshedChanges.wait(timeout: .seconds(5)) { true }
        XCTAssertNotEqual(refreshed.tokens().refreshToken, tokens.refreshToken)
        refreshed.close()

        // Closing disconnects: the first client sees the second user go
        // offline.
        guard case .connected(let other) = await auth.connect(tokens: second, listener: Changes())
        else { return XCTFail("the second user did not connect") }
        let otherID = other.state().me.id
        let presence = { @Sendable in client.state().members.first { $0.id == otherID }?.status }
        try await changes.wait(timeout: .seconds(10)) { presence() == .online }
        XCTAssertEqual(client.takeSounds(channel: nil), [])
        _ = try await other.sendMessage(channelId: state.channels[2].id, content: "hello", files: [])
        try await changes.wait(timeout: .seconds(10)) {
            client.takeSounds(channel: nil) == [.message]
        }
        XCTAssertEqual(client.takeSounds(channel: nil), [])
        XCTAssertEqual(other.takeSounds(channel: nil), [])
        let player = try AVAudioPlayer(data: soundData(sound: .message))
        XCTAssertGreaterThan(player.duration, 0)
        other.close()
        XCTAssertEqual(other.status(), .stopped(code: 1000, reason: "closed"))
        try await changes.wait(timeout: .seconds(10)) { presence() == .offline }
    }

    func testChangePasswordRenewsTokensAndTheListenerHears() async throws {
        let url = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_SERVER_URL"])
        let auth = Auth(baseUrl: url)
        let identity = "ios-c-\(UUID().uuidString.prefix(8).lowercased())"
        let tokens = try await signIn(auth, identity)
        let changes = Changes()
        guard case .connected(let client) = await auth.connect(tokens: tokens, listener: changes)
        else { return XCTFail("connect failed") }
        defer { client.close() }
        try await changes.wait(timeout: .seconds(5)) { true }

        do {
            try await client.changePassword(current: "wrong", new: "a-new-password")
            XCTFail("a wrong current password changed it")
        } catch RipcordError.Api(let code, _, let field, _) {
            XCTAssertEqual(code, .badRequest)
            XCTAssertEqual(field, "password")
        }

        try await client.changePassword(current: "\(identity)-password", new: "a-new-password")
        try await changes.wait(timeout: .seconds(5)) {
            client.tokens().refreshToken != tokens.refreshToken && client.generation() > 1 && client.status() == .connected
        }
        XCTAssertEqual(client.status(), .connected)
        guard case .ok(let renewed) = try await auth.login(
            request: LoginRequest(identity: identity, password: "a-new-password"))
        else { return XCTFail("the new password did not sign in") }
        guard case .connected(let second) = await auth.connect(tokens: renewed, listener: Changes())
        else { return XCTFail("second device did not connect") }
        defer { second.close() }
        try await second.signOutEverywhere()
        try await changes.wait(timeout: .seconds(5)) {
            if case .stopped = client.status() { return true }
            return false
        }
        guard case .failed(.Closed(4003?, _), _) = await auth.connect(tokens: renewed, listener: Changes())
        else { return XCTFail("revoked device reconnected") }
    }

    func testOwnerResetRequiresANewPasswordAndNamesThePublicOwner() async throws {
        let env = ProcessInfo.processInfo.environment
        let auth = Auth(baseUrl: try XCTUnwrap(env["RIPCORD_SERVER_URL"]))
        let login = try XCTUnwrap(env["RIPCORD_OWNER_IDENTITY"])
        let password = try XCTUnwrap(env["RIPCORD_OWNER_PASSWORD"])
        guard case .ok(let tokens) = try await auth.login(request: LoginRequest(identity: login, password: password)),
            case .connected(let owner) = await auth.connect(tokens: tokens, listener: Changes())
        else { return XCTFail("fixture Owner did not connect") }
        defer { owner.close() }

        let identity = "ios-reset-\(UUID().uuidString.prefix(8).lowercased())"
        let old = try await signIn(auth, identity)
        guard case .connected(let member) = await auth.connect(tokens: old, listener: Changes())
        else { return XCTFail("member did not connect") }
        defer { member.close() }
        let ownerID = owner.state().me.id
        let name = try XCTUnwrap(member.state().members.first { $0.id == ownerID }?.name)
        XCTAssertNotEqual(name, login)
        let temporary = "temporary-\(identity)"
        try await owner.resetUserPassword(
            userId: member.state().me.id, ownerPassword: password, ownerCode: "", newPassword: temporary)
        guard case .failed(.Closed(4003?, _), _) = await auth.connect(tokens: old, listener: Changes())
        else { return XCTFail("reset did not revoke the old session") }
        guard case .ok(let fresh) = try await auth.login(request: LoginRequest(identity: identity, password: temporary)),
            case .connected(let restricted) = await auth.connect(tokens: fresh, listener: Changes())
        else { return XCTFail("temporary password did not sign in") }
        defer { restricted.close() }
        let state = restricted.state()
        XCTAssertTrue(state.me.mustChangePassword)
        XCTAssertTrue(state.channels.isEmpty)
        let notice = try XCTUnwrap(state.me.resetNotices.first)
        XCTAssertTrue(notice.hasPrefix("Owner \(name) (#\(ownerID)) reset your password at "))
        XCTAssertFalse(notice.contains(login))
    }

    @MainActor
    func testPlayAndSeekAttachmentAfterTokenExpiry() async throws {
        let url = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_SERVER_URL"])
        let auth = Auth(baseUrl: url)
        let identity = "ios-media-\(UUID().uuidString.prefix(8).lowercased())"
        guard case .ok(let tokens) = try await auth.login(
            request: LoginRequest(identity: identity, password: "\(identity)-password"))
        else { return XCTFail("login failed") }
        guard case .connected(let client) = await auth.connect(tokens: tokens, listener: Changes())
        else { return XCTFail("connect failed") }
        defer { client.close() }
        let gallery = try XCTUnwrap(client.state().channels.first { $0.name == "gallery" })
        let page = try await client.listMessages(channelId: gallery.id, before: nil, limit: 10)
        let file = try XCTUnwrap(page.messages.flatMap(\.files).first { $0.originalName == "recording.wav" })
        try await playAndSeek(client, file, to: 45)

        // A generated 12s H.264 clip with a moving stripe switches from blue to red at 6s.
        let clip = try XCTUnwrap(Bundle(for: SignInTests.self).url(forResource: "seek", withExtension: "mp4"))
        let upload = try await client.upload(fileName: "seek.mp4", bytes: Data(contentsOf: clip))
        let message = try await client.sendMessage(channelId: gallery.id, content: "", files: [upload.id])
        let video = try XCTUnwrap(message.files.first)
        XCTAssertEqual(video.mimeType, "video/mp4")
        try await playAndSeek(client, video, to: 9)
        try await client.deleteMessage(messageId: message.id)
    }

    @MainActor
    private func playAndSeek(_ client: Client, _ file: FileRef, to seconds: Double) async throws {
        let tokens = client.tokens()
        client.expireAccessTokenForTesting()
        let loader = AttachmentLoader(client: client, file: file)
        defer { loader.stop() }
        let player = loader.player
        let output = AVPlayerItemVideoOutput(pixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA
        ])
        if file.mimeType == "video/mp4" { player.currentItem?.add(output) }
        player.play()
        for _ in 0..<100 where !(player.currentTime().seconds > 0.1) {
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTAssertGreaterThan(player.currentTime().seconds, 0.1, String(describing: player.currentItem?.error))
        XCTAssertNotEqual(client.tokens().refreshToken, tokens.refreshToken)
        let sought = await player.seek(to: CMTime(seconds: seconds, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero)
        XCTAssertTrue(sought)
        XCTAssertEqual(player.currentTime().seconds, seconds, accuracy: 1)
        guard file.mimeType == "video/mp4" else { return }
        for _ in 0..<40 where !output.hasNewPixelBuffer(forItemTime: player.currentTime()) {
            try await Task.sleep(for: .milliseconds(50))
        }
        let frame = try XCTUnwrap(output.copyPixelBuffer(forItemTime: player.currentTime(), itemTimeForDisplay: nil))
        CVPixelBufferLockBaseAddress(frame, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(frame, .readOnly) }
        let pixel = try XCTUnwrap(CVPixelBufferGetBaseAddress(frame)).assumingMemoryBound(to: UInt8.self)
        XCTAssertGreaterThan(pixel[2], pixel[0], "expected a red frame from the second half after seeking")
    }

    private func signIn(_ auth: Auth, _ identity: String) async throws -> Tokens {
        let response = try await auth.login(
            request: LoginRequest(identity: identity, password: "\(identity)-password"))
        guard case .ok(let tokens) = response else {
            XCTFail("\(identity) unexpectedly needs 2FA")
            throw CancellationError()
        }
        return tokens
    }
}

/// Turns change notifications into an async stream, as the app's
/// `@Observable` model will.
private final class Changes: ChangeListener {
    private let stream: AsyncStream<Void>
    private let continuation: AsyncStream<Void>.Continuation

    init() {
        (stream, continuation) = AsyncStream.makeStream(bufferingPolicy: .bufferingNewest(1))
    }

    func changed() {
        continuation.yield()
    }

    func message(event: MessageEvent) {}

    /// Waits for a change after which `done` holds.
    func wait(timeout: Duration, until done: @escaping @Sendable () -> Bool) async throws {
        let stream = stream
        try await withThrowingTaskGroup(of: Void.self) { group in
            group.addTask {
                for await _ in stream where done() { return }
            }
            group.addTask {
                try await Task.sleep(for: timeout)
                throw CancellationError()
            }
            defer { group.cancelAll() }
            do {
                try await group.next()
            } catch {
                XCTFail("no change made it true within \(timeout)")
                throw error
            }
        }
    }
}
