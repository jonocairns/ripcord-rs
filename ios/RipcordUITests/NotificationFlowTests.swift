import XCTest

/// Only authorization, the APNs address and the notification tap are synthetic.
/// Choices go to the fixture server through the same UniFFI calls as on device.
final class NotificationFlowTests: RipcordUITestCase {
    private let identity = "ios-alert-\(UUID().uuidString.prefix(8).lowercased())"

    @MainActor private func openSettings() {
        let you = app.buttons["tabYou"]
        XCTAssertTrue(you.waitForExistence(timeout: 20))
        you.tap()
        app.buttons["Notifications"].tap()
    }

    @MainActor private func enable() async throws {
        try launchFresh(environment: ["RIPCORD_SYNTHETIC_ALERTS": "abcd"])
        signIn(identity)
        openSettings()
        let enable = app.buttons["Enable notifications"]
        XCTAssertTrue(enable.waitForExistence(timeout: 10))
        enable.tap()
        let row = app.buttons["textAlert-Text channel default"]
        await waitUntil(row, NSPredicate(format: "exists == true AND isEnabled == true"))
        XCTAssertEqual(row.value as? String, "Mentions only")
        XCTAssertEqual(app.switches["directAlerts"].firstMatch.value as? String, "1")
    }

    @MainActor private func relaunch(_ state: ClientState, kind: String, channel: Int64, message: Int64? = nil,
                                     token: String = "beef") throws {
        var tap: [String: Any] = ["kind": kind, "serverId": state.server.id,
                                  "userId": state.me.id, "channelId": channel]
        tap["messageId"] = message
        app.terminate()
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launchEnvironment["RIPCORD_SYNTHETIC_ALERTS"] = token
        app.launchEnvironment["RIPCORD_SYNTHETIC_ALERT_TAP"] = String(decoding: try JSONSerialization.data(withJSONObject: tap), as: UTF8.self)
        app.launch()
    }

    @MainActor func testChoicesSurviveRefreshAndTapOnlyOpensTheInvitation() async throws {
        try await enable()
        capture("notifications-defaults")
        let text = app.buttons["textAlert-General Text"]
        XCTAssertEqual(text.value as? String, "Default")
        text.tap()
        XCTAssertTrue(app.buttons["All messages"].waitForExistence(timeout: 5))
        capture("notifications-options")
        app.buttons["All messages"].tap()
        await waitUntil(text, NSPredicate(format: "value == 'All messages'"))
        app.buttons["textAlert-Text channel default"].tap()
        app.buttons["Off"].tap()
        await waitUntil(app.buttons["textAlert-Text channel default"], NSPredicate(format: "value == 'Off'"))
        let direct = app.switches["directAlerts"].firstMatch
        // SwiftUI exposes the entire row, but only the switch itself toggles.
        direct.coordinate(withNormalizedOffset: CGVector(dx: 0.87, dy: 0.5)).tap()
        await waitUntil(direct, NSPredicate(format: "value == '0'"))
        capture("notifications-custom")
        app.swipeUp()
        let row = app.buttons["voiceAlert-General Voice 2"]
        XCTAssertEqual(row.value as? String, "Alerts off")
        row.tap()
        await waitUntil(row, NSPredicate(format: "value == 'Alerts on'"))
        XCTAssertEqual(app.buttons["voiceAlert-General Voice"].value as? String, "Alerts off")
        capture("notifications-voice")

        let peer = try await Peer.connect(identity: identity)
        let state = peer.client.state()
        peer.client.close()
        let channel = try XCTUnwrap(state.channels.first { $0.name == "General Voice 2" })
        app.launchEnvironment["RIPCORD_STALE_ACCESS_TOKEN"] = "1"
        try relaunch(state, kind: "voice-activity", channel: channel.id)
        XCTAssertTrue(app.buttons["joinVoice"].waitForExistence(timeout: 20))
        XCTAssertTrue(app.navigationBars["General Voice 2"].exists)
        XCTAssertFalse(app.buttons["openVoice"].exists)
        app.navigationBars.buttons.firstMatch.tap()
        openSettings()
        await waitUntil(text, NSPredicate(format: "exists == true AND isEnabled == true"))
        XCTAssertEqual(text.value as? String, "All messages")
        XCTAssertEqual(app.buttons["textAlert-Text channel default"].value as? String, "Off")
        XCTAssertEqual(direct.value as? String, "0")
        app.swipeUp()
        XCTAssertEqual(row.value as? String, "Alerts on")
        app.buttons["Turn off notifications"].tap()
        let enable = app.buttons["Enable notifications"]
        await waitUntil(enable, NSPredicate(format: "exists == true AND isEnabled == true"))

        // The old tap is still present, but this installation has opted out.
        app.terminate()
        app.launch()
        openSettings()
        XCTAssertTrue(enable.waitForExistence(timeout: 5))
    }

    @MainActor func testColdStartOpensPairGroupAndMentionUntilPermissionIsRevoked() async throws {
        try await enable()
        let device = try await Peer.connect(identity: identity).client
        let first = try await Peer.connect(identity: "x-\(identity)").client
        let second = try await Peer.connect(identity: "y-\(identity)").client
        defer { device.close(); first.close(); second.close() }
        let state = device.state()
        let pair = try await first.sendDirect(peerId: state.me.id, content: "Pair message")
        let group = try await device.createGroup(userIds: [first.state().me.id, second.state().me.id], name: "Book club")
        let post = try await first.sendMessage(channelId: group.id, content: "Group message", files: [])
        try relaunch(state, kind: "direct-message", channel: pair.channelId, message: pair.id)
        XCTAssertTrue(message(containing: "Pair message").waitForExistence(timeout: 20))
        try relaunch(state, kind: "direct-message", channel: group.id, message: post.id)
        XCTAssertTrue(message(containing: "Group message").waitForExistence(timeout: 20))
        XCTAssertTrue(app.buttons["chatTitle"].label.contains("Book club"))
        let channel = try XCTUnwrap(state.channels.first { $0.name == "General Text 2" })
        let mention = try await first.sendMessage(channelId: channel.id, content: "Hello <@\(state.me.id)>", files: [])
        // A regular message must not open a mentions-only channel.
        app.launchArguments = ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"]
        try relaunch(state, kind: "channel-message", channel: channel.id, message: mention.id)
        openSettings()
        XCTAssertTrue(app.buttons["textAlert-Text channel default"].waitForExistence(timeout: 5))
        capture("notifications-large")
        app.launchArguments = []
        try relaunch(state, kind: "mention", channel: channel.id, message: mention.id)
        XCTAssertTrue(composer.waitForExistence(timeout: 20))
        XCTAssertTrue(app.descendants(matching: .any)["chatTitle"].label.contains(channel.name))
        try relaunch(state, kind: "mention", channel: channel.id, message: mention.id, token: "revoked")
        openSettings()
        XCTAssertTrue(app.buttons["Open iOS Settings"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Clear saved notification choices"].exists)
        XCTAssertFalse(app.buttons["Turn off notifications"].exists)
        capture("notifications-revoked")
        try relaunch(state, kind: "mention", channel: channel.id, message: mention.id)
        XCTAssertTrue(composer.waitForExistence(timeout: 20))
        XCTAssertTrue(app.descendants(matching: .any)["chatTitle"].label.contains(channel.name))
    }

    @MainActor func testNotificationDenialLeavesThisDeviceOff() throws {
        try launchFresh(environment: ["RIPCORD_SYNTHETIC_ALERTS": "deny"])
        signIn()
        openSettings()
        let enable = app.buttons["Enable notifications"]
        XCTAssertTrue(enable.waitForExistence(timeout: 5))
        capture("notifications-off")
        enable.tap()
        XCTAssertTrue(app.buttons["Open iOS Settings"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Clear saved notification choices"].exists)
        XCTAssertFalse(app.buttons["Turn off notifications"].exists)
        capture("notifications-denied")
        app.terminate()
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launchEnvironment["RIPCORD_SYNTHETIC_ALERTS"] = "abcd"
        app.launch()
        openSettings()
        XCTAssertTrue(enable.waitForExistence(timeout: 5))
    }
}
