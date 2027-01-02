import XCTest

/// Only authorization, the APNs address and the notification tap are synthetic.
/// Choices go to the fixture server through the same UniFFI calls as on device.
final class NotificationFlowTests: RipcordUITestCase {
    private let identity = "ios-alert-\(UUID().uuidString.prefix(8).lowercased())"

    @MainActor private func openSettings() {
        let you = app.buttons["tabYou"]
        XCTAssertTrue(you.waitForExistence(timeout: 20))
        you.tap()
        let notifications = app.buttons["Notifications"]
        if !notifications.exists { app.swipeUp() }
        notifications.tap()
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
        await waitUntil(direct, NSPredicate(format: "exists == true AND isEnabled == true AND value == '0'"))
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

    @MainActor func testColdTapOpensPrivateMessageOnlyWithPermission() async throws {
        try await enable()
        let device = try await Peer.connect(identity: identity).client
        let sender = try await Peer.connect(identity: "x-\(identity)").client
        defer { device.close(); sender.close() }
        let state = device.state()
        let pair = try await sender.sendDirect(peerId: state.me.id, content: "Pair message")
        app.launchArguments = ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"]
        try relaunch(state, kind: "direct-message", channel: pair.channelId, message: pair.id)
        XCTAssertTrue(message(containing: "Pair message").waitForExistence(timeout: 20))
        app.navigationBars.buttons.firstMatch.tap()
        openSettings()
        XCTAssertTrue(app.buttons["textAlert-Text channel default"].waitForExistence(timeout: 5))
        capture("notifications-large")
        app.launchArguments = []
        try relaunch(state, kind: "direct-message", channel: pair.channelId, message: pair.id, token: "revoked")
        openSettings()
        XCTAssertFalse(message(containing: "Pair message").exists)
        XCTAssertTrue(app.buttons["Open iOS Settings"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Clear saved notification choices"].exists)
        XCTAssertFalse(app.buttons["Turn off notifications"].exists)
        capture("notifications-revoked")
        try relaunch(state, kind: "direct-message", channel: pair.channelId, message: pair.id)
        XCTAssertTrue(message(containing: "Pair message").waitForExistence(timeout: 20))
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
