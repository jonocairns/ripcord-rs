import XCTest

@testable import Ripcord

final class ReconnectTests: XCTestCase {
    @MainActor
    private func signInThroughProxy() async throws -> (SessionModel, Client, URL) {
        let environment = ProcessInfo.processInfo.environment
        let control = URL(fileURLWithPath: try XCTUnwrap(environment["RIPCORD_CONTROL_DIR"]))
        let down = control.appendingPathComponent("proxy-down")
        let store = KeychainStore(service: UUID().uuidString)
        let session = SessionModel(store: store)
        addTeardownBlock { @MainActor in
            InteractionSounds.onPlay = nil
            try? FileManager.default.removeItem(at: down)
            session.client?.close()
            try? store.clear()
        }
        session.serverURL = try XCTUnwrap(environment["RIPCORD_PROXY_URL"])
        session.identity = "ios-resume-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn()
        let client = try XCTUnwrap(session.client, session.errorMessage ?? "sign-in failed")
        return (session, client, down)
    }

    @MainActor
    func testVoiceAlertSurvivesLookupFailureBeforeReconnect() async throws {
        let (session, _, down) = try await signInThroughProxy()
        let state = try XCTUnwrap(session.state)
        let channel = try XCTUnwrap(state.channels.first { $0.name == "General Voice 2" })
        let notifications = VoiceNotifications()
        let tap = try XCTUnwrap(VoiceNotifications.Destination([
            "kind": "voice-activity", "serverId": state.server.id,
            "userId": state.me.id, "channelId": channel.id,
        ]))
        let completed = expectation(description: "Notification acknowledged on main before lookup")
        DispatchQueue.global().async {
            notifications.receive(tap) {
                XCTAssertTrue(Thread.isMainThread)
                completed.fulfill()
            }
        }
        await fulfillment(of: [completed], timeout: 3)
        XCTAssertEqual(notifications.destination, tap)

        // Force the ordering where the request fails while Swift still sees
        // a connected session. Use the real fixture for opt-in and the retry.
        let revision = session.alertRevision
        let first = await notifications.consumeTap(session) { client, device in
            try await client.setVoiceAlerts(deviceId: device, channelIds: [channel.id], deviceToken: "aabb")
            throw RipcordError.Closed(code: nil, reason: "")
        }
        XCTAssertNil(first)
        XCTAssertEqual(session.status, .connected)
        XCTAssertEqual(notifications.destination, tap)
        try Data().write(to: down)
        for _ in 0..<100 where session.status == .connected {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(session.status, .reconnecting)
        try FileManager.default.removeItem(at: down)
        for _ in 0..<300 where session.alertRevision == revision {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertGreaterThan(session.alertRevision, revision)
        let retry = await notifications.consumeTap(session)
        XCTAssertEqual(retry, channel.id)
        XCTAssertNil(notifications.destination)
        XCTAssertNil(session.voice?.channelId)
    }

    @MainActor
    func testQuickRecoveryCancelsTheWarningAndDisconnectCue() async throws {
        let (session, client, down) = try await signInThroughProxy()
        let generation = client.generation()
        var disconnects = 0
        InteractionSounds.onPlay = { if $0 == .disconnect { disconnects += 1 } }

        try Data().write(to: down)
        for _ in 0..<100 where session.status == .connected {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(session.status, .reconnecting)
        XCTAssertFalse(session.showsReconnectWarning)
        try FileManager.default.removeItem(at: down)

        // Wait past the original warning deadline, even if the retry was quick.
        try await Task.sleep(for: .milliseconds(2300))
        XCTAssertGreaterThan(client.generation(), generation)
        XCTAssertEqual(session.status, .connected)
        XCTAssertFalse(session.showsReconnectWarning)
        XCTAssertEqual(disconnects, 0)
    }

    @MainActor
    func testServerKickPlaysOneDisconnectWithoutRetrying() async throws {
        let (session, client, _) = try await signInThroughProxy()
        var disconnects = 0
        InteractionSounds.onPlay = { if $0 == .disconnect { disconnects += 1 } }

        try await client.signOutEverywhere()
        for _ in 0..<100 where session.phase == .signedIn {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(session.phase, .signedOut)
        XCTAssertEqual(session.errorMessage, "Signed out on all devices.")
        XCTAssertEqual(disconnects, 1)
    }

    @MainActor
    func testRevocationOnRetryPlaysOneDisconnectBeforeOrAfterTheWarning() async throws {
        for waitForWarning in [false, true] {
            let (session, client, down) = try await signInThroughProxy()
            var disconnects = 0
            InteractionSounds.onPlay = { if $0 == .disconnect { disconnects += 1 } }

            // Revoke the refresh token without kicking the live socket. Only
            // the retry will find out that the session has ended.
            try await Auth(baseUrl: session.serverURL).logout(refreshToken: client.tokens().refreshToken)
            client.expireAccessTokenForTesting()
            try Data().write(to: down)
            for _ in 0..<200 where session.status == .connected || (waitForWarning && !session.showsReconnectWarning) {
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTAssertEqual(session.status, .reconnecting)
            XCTAssertEqual(session.showsReconnectWarning, waitForWarning)
            XCTAssertEqual(disconnects, waitForWarning ? 1 : 0)
            try FileManager.default.removeItem(at: down)

            for _ in 0..<300 where session.phase == .signedIn {
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTAssertEqual(session.phase, .signedOut)
            XCTAssertEqual(session.errorMessage, "Your session expired. Sign in again.")
            XCTAssertEqual(disconnects, 1, "warning already played: \(waitForWarning)")
        }
    }
}
