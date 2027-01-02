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
        await session.signIn(mode: .register)
        let client = try XCTUnwrap(session.client, session.errorMessage ?? "sign-in failed")
        return (session, client, down)
    }

    @MainActor
    func testVoiceAlertSurvivesLookupFailureBeforeReconnect() async throws {
        let (session, _, down) = try await signInThroughProxy()
        let state = try XCTUnwrap(session.state)
        let channel = try XCTUnwrap(state.channels.first { $0.name == "General Voice 2" })
        let notifications = PushNotifications()
        let tap = try XCTUnwrap(PushNotifications.Destination([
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
        let text = try XCTUnwrap(state.channels.first { $0.kind == .text }?.id)
        let mention = try XCTUnwrap(PushNotifications.Destination([
            "kind": "mention", "serverId": state.server.id, "userId": state.me.id, "channelId": text, "messageId": 1,
        ]))
        let settings = PushSettings(enabled: true, eligibleVoiceChannelIds: [channel.id], eligibleTextChannelIds: [],
                                    preferences: PushPreferences(directMessages: false, defaultText: .mentions,
                                                                 textOverrides: [], voiceChannelIds: [channel.id]))
        XCTAssertEqual(notifications.presentation(for: tap, in: session, settings: settings), [.banner, .list, .sound])
        XCTAssertEqual(notifications.presentation(for: mention, in: session, settings: settings), [.banner, .list])
        try Data().write(to: down)
        for _ in 0..<100 where session.status == .connected {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(session.status, .reconnecting)
        XCTAssertEqual(notifications.presentation(for: mention, in: session, settings: settings), [.banner, .list, .sound])
        UserDefaults.standard.set(false, forKey: InteractionSounds.enabledKey)
        XCTAssertEqual(notifications.presentation(for: tap, in: session, settings: settings), [.banner, .list])
        XCTAssertEqual(notifications.presentation(for: mention, in: session, settings: settings), [.banner, .list])
        UserDefaults.standard.removeObject(forKey: InteractionSounds.enabledKey)
        let offline = await notifications.consumeTap(session)
        XCTAssertNil(offline)
        XCTAssertEqual(notifications.destination, tap)
        try FileManager.default.removeItem(at: down)
        for _ in 0..<300 where session.alertRevision == revision {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertGreaterThan(session.alertRevision, revision)
        let retry = await notifications.consumeTap(session)
        XCTAssertEqual(retry, .channel(channel.id))
        XCTAssertNil(notifications.destination)
        XCTAssertNil(session.voice?.channelId)
    }

    @MainActor
    func testForegroundAlertsRequireCurrentAccessPreferencesAndAnotherRoom() async throws {
        let (session, client, _) = try await signInThroughProxy()
        let state = try XCTUnwrap(session.state)
        let text = try XCTUnwrap(state.channels.first { $0.name == "General Text" }?.id)
        let other = try XCTUnwrap(state.channels.first { $0.name == "General Text 2" }?.id)
        let peer = try XCTUnwrap(state.members.first { $0.id != state.me.id && !$0.banned }?.id)
        let pair = try await client.sendDirect(peerId: peer, content: "Hello")
        let incoming = try XCTUnwrap(PushNotifications.Destination([
            "kind": "direct-message", "serverId": state.server.id, "userId": state.me.id,
            "channelId": pair.channelId, "messageId": pair.id,
        ]))
        await incoming.waitForDirect(in: session)
        let notifications = PushNotifications()
        var settings = PushSettings(enabled: true, eligibleVoiceChannelIds: [], eligibleTextChannelIds: [text, other],
                                    preferences: PushPreferences(directMessages: true, defaultText: .mentions,
                                        textOverrides: [TextAlertOverride(channelId: other, mode: .all)], voiceChannelIds: []))
        func presents(_ kind: String, _ channel: Int64, user: Int64? = nil, server: String? = nil) throws -> Bool {
            let alert = try XCTUnwrap(PushNotifications.Destination([
                "kind": kind, "serverId": server ?? state.server.id, "userId": user ?? state.me.id,
                "channelId": channel, "messageId": channel < 0 ? pair.id : 42,
            ]))
            return notifications.presentation(for: alert, in: session, settings: settings).contains(.banner)
        }
        notifications.visibleRoom = .channel(text)
        XCTAssertFalse(try presents("mention", text))
        XCTAssertTrue(try presents("channel-message", other))
        XCTAssertTrue(try presents("direct-message", pair.channelId))
        notifications.visibleRoom = .peer(peer)
        XCTAssertFalse(try presents("direct-message", pair.channelId))
        XCTAssertTrue(try presents("mention", text))
        XCTAssertFalse(try presents("channel-message", text))
        XCTAssertFalse(try presents("mention", text, user: peer))
        XCTAssertFalse(try presents("mention", text, server: "another-server"))
        settings.eligibleTextChannelIds = [other]
        XCTAssertTrue(try presents("mention", text))
        XCTAssertFalse(try presents("mention", Int64.max))
        settings.preferences?.textOverrides[0].mode = .off
        XCTAssertFalse(try presents("mention", other))
        notifications.visibleRoom = nil
        settings.preferences?.directMessages = false
        XCTAssertFalse(try presents("direct-message", pair.channelId))
        XCTAssertTrue(try presents("mention", text))
        await session.signOut()
        XCTAssertFalse(try presents("mention", text))
    }

    @MainActor
    func testTapsRespectMentionModeAndCurrentGroupMembership() async throws {
        let (session, client, _) = try await signInThroughProxy()
        let state = try XCTUnwrap(session.state)
        let text = try XCTUnwrap(state.channels.first { $0.kind == .text }?.id)
        let ids = state.members.filter { ["Ava", "Ben"].contains($0.name) }.map(\.id)
        let group = try await client.createGroup(userIds: ids, name: nil)
        let notifications = PushNotifications()
        let settings = PushSettings(enabled: true, eligibleVoiceChannelIds: [], eligibleTextChannelIds: [text],
                                    preferences: PushPreferences(directMessages: true, defaultText: .mentions,
                                                                 textOverrides: [], voiceChannelIds: []))
        func route(_ kind: String, _ channel: Int64) async throws -> ChatDestination? {
            let tap = try XCTUnwrap(PushNotifications.Destination([
                "kind": kind, "serverId": state.server.id, "userId": state.me.id,
                "channelId": channel, "messageId": channel < 0 ? -1 : 1,
            ]))
            await withCheckedContinuation { done in notifications.receive(tap) { done.resume() } }
            XCTAssertEqual(notifications.destination, tap)
            let destination = await notifications.consumeTap(session) { _, _ in settings }
            XCTAssertNil(notifications.destination)
            return destination
        }
        let message = try await route("channel-message", text)
        XCTAssertNil(message)
        let mention = try await route("mention", text)
        XCTAssertEqual(mention, .channel(text))
        let joined = try await route("direct-message", group.id)
        XCTAssertEqual(joined, .group(group.id))
        try await client.leaveGroup(channelId: group.id)
        for _ in 0..<100 where session.state?.directs.isEmpty != true {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(session.state?.directs, [])
        let left = try await route("direct-message", group.id)
        XCTAssertNil(left)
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
