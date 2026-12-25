import XCTest

/// Only authorization, the APNs address and the notification tap are synthetic.
/// Choices go to the fixture server through the same UniFFI calls as on device.
final class VoiceAlertFlowTests: RipcordUITestCase {
    @MainActor
    private func openAlerts() async -> XCUIElement {
        let you = app.buttons["tabYou"]
        XCTAssertTrue(you.waitForExistence(timeout: 20))
        you.tap()
        app.buttons["Voice alerts"].tap()
        let row = app.buttons["voiceAlert-General Voice 2"]
        await waitUntil(row, NSPredicate(format: "exists == true AND isEnabled == true AND isHittable == true"))
        XCTAssertFalse(app.buttons["voiceAlert-General Text"].exists)
        return row
    }

    @MainActor
    func testChoicesSurviveRefreshAndTapOnlyOpensTheInvitation() async throws {
        let identity = "ios-alert-\(UUID().uuidString.prefix(8).lowercased())"
        try launchFresh(environment: ["RIPCORD_SYNTHETIC_ALERTS": "abcd"])
        signIn(identity)
        let row = await openAlerts()
        XCTAssertEqual(row.value as? String, "Alerts off")
        row.tap()
        await waitUntil(row, NSPredicate(format: "value == 'Alerts on'"))
        XCTAssertEqual(app.buttons["voiceAlert-General Voice"].value as? String, "Alerts off")
        capture("voice-alerts")

        let peer = try await Peer.connect(identity: identity)
        let state = peer.client.state()
        peer.client.close()
        let channel = try XCTUnwrap(state.channels.first { $0.name == "General Voice 2" })
        let tap: [String: Any] = ["kind": "voice-activity", "serverId": state.server.id,
                                  "userId": state.me.id, "channelId": channel.id]
        app.terminate()
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launchEnvironment["RIPCORD_STALE_ACCESS_TOKEN"] = "1"
        app.launchEnvironment["RIPCORD_SYNTHETIC_ALERTS"] = "beef"
        app.launchEnvironment["RIPCORD_SYNTHETIC_ALERT_TAP"] = String(decoding: try JSONSerialization.data(withJSONObject: tap), as: UTF8.self)
        app.launch()
        XCTAssertTrue(app.buttons["joinVoice"].waitForExistence(timeout: 20))
        XCTAssertTrue(app.navigationBars["General Voice 2"].exists)
        XCTAssertFalse(app.buttons["openVoice"].exists)
        app.navigationBars.buttons.firstMatch.tap()
        let saved = await openAlerts()
        XCTAssertEqual(saved.value as? String, "Alerts on")
        app.buttons["Turn off all voice alerts"].tap()
        await waitUntil(saved, NSPredicate(format: "value == 'Alerts off'"))

        // The old tap is still present, but this installation has opted out.
        app.terminate()
        app.launch()
        let cleared = await openAlerts()
        XCTAssertEqual(cleared.value as? String, "Alerts off")
    }

    @MainActor
    func testNotificationDenialLeavesTheChannelOff() async throws {
        try launchFresh(environment: ["RIPCORD_SYNTHETIC_ALERTS": "deny"])
        signIn()
        let row = await openAlerts()
        row.tap()
        XCTAssertTrue(app.buttons["Open iOS Settings"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Turn off all voice alerts"].exists)
        capture("voice-alerts-denied")
        app.terminate()
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launchEnvironment["RIPCORD_SYNTHETIC_ALERTS"] = "abcd"
        app.launch()
        let unchanged = await openAlerts()
        XCTAssertEqual(unchanged.value as? String, "Alerts off")
    }
}
