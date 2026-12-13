import AVFoundation
import XCTest

@testable import Ripcord

/// Signs in through the Rust core against the live server that
/// rust/scripts/e2e-ios.sh starts and names in `RIPCORD_SERVER_URL`.
final class SignInTests: XCTestCase {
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
        XCTAssertEqual(state.server.name, "ripcord")
        XCTAssertEqual(state.me.identity, "ios-a-\(run)")
        // The seeded channels, then the fixture's: a member sees the
        // read-only #announcements but not the private #moderators.
        XCTAssertEqual(
            state.channels.map(\.name),
            [
                "General Text", "General Voice", "General Text 2", "General Voice 2", "announcements",
                "history", "stage", "gallery",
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
            client.tokens().refreshToken != tokens.refreshToken
        }
        XCTAssertEqual(client.status(), .connected)
        guard case .ok = try await auth.login(
            request: LoginRequest(identity: identity, password: "a-new-password"))
        else { return XCTFail("the new password did not sign in") }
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
