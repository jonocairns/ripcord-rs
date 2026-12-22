import XCTest

/// Sign-in, resuming, and signing out. Each test signs in a new user.
final class SessionFlowTests: RipcordUITestCase {
    @MainActor
    func testSignInShowsTheServerAndItsChannels() throws {
        try launchFresh()
        XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 15))
        XCTAssertTrue(app.staticTexts["trustNotice"].label.contains("including DMs"))
        capture("sign-in")
        signIn()

        XCTAssertEqual(app.buttons["serverMenu"].label, "ripcord")
        XCTAssertTrue(app.buttons["tabChannels"].isSelected)
        for name in ["General Text", "General Text 2"] {
            XCTAssertTrue(app.buttons["channel-\(name)"].exists, name)
        }
        for name in ["General Voice", "General Voice 2"] {
            XCTAssertTrue(app.buttons["channel-\(name)"].exists, name)
        }
        XCTAssertTrue(app.staticTexts["Text Channels"].exists)
        XCTAssertTrue(app.staticTexts["Voice Channels"].exists)

        app.buttons["showMembers"].tap()
        XCTAssertTrue(app.buttons["closeMembers"].waitForExistence(timeout: 5))
        app.buttons["closeMembers"].tap()
        app.buttons["tabYou"].tap()
        XCTAssertTrue(app.staticTexts[try fixture("RIPCORD_SERVER_URL")].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["trustNotice"].label.contains("end-to-end encryption"))
        capture("server-settings")
        app.buttons["About Ripcord"].tap()
        XCTAssertTrue(app.navigationBars["About"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Ripcord"].exists)
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Version '")).firstMatch.exists)
        for title in ["Source code", "Run your own server", "Report a problem", "MIT License"] {
            XCTAssertTrue(app.links[title].isHittable, title)
        }
        capture("about")
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["tabYou"].isSelected)
        app.buttons["Change password"].tap()
        XCTAssertTrue(app.secureTextFields["currentPassword"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["tabChannels"].exists)
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["tabYou"].isSelected)
        app.buttons["tabChannels"].tap()
        openChannel("General Text")
        XCTAssertTrue(app.descendants(matching: .any)["chatTitle"].exists)
    }

    @MainActor
    func testOfflineRelaunchKeepsTheSavedSession() throws {
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"))
        signIn()
        app.terminate()
        let down = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR")).appendingPathComponent("proxy-down")
        try Data().write(to: down)
        addTeardownBlock { try? FileManager.default.removeItem(at: down) }
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launch()
        XCTAssertTrue(app.buttons["Try again"].waitForExistence(timeout: 20))
        XCTAssertTrue(app.buttons["Sign out"].isHittable)
        capture("offline")
        try FileManager.default.removeItem(at: down)
        app.buttons["Try again"].tap()
        XCTAssertTrue(app.buttons["tabChannels"].waitForExistence(timeout: 20))
        XCTAssertFalse(app.textFields["identity"].exists)
    }

    @MainActor
    func testReturningDuringAnOutageGivesReconnectTimeBeforeWarning() async throws {
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"))
        signIn()
        let down = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
            .appendingPathComponent("proxy-down")
        addTeardownBlock { try? FileManager.default.removeItem(at: down) }
        let banner = app.staticTexts["reconnecting"]
        let account = app.buttons["tabYou"]
        XCTAssertEqual(account.value as? String, "Online")

        XCUIDevice.shared.press(.home)
        try Data().write(to: down)
        // Time spent in the background must not exhaust the grace period.
        try await Task.sleep(for: .seconds(3))
        app.activate()
        // Let the Home Screen zoom finish before checking the visible list.
        try await Task.sleep(for: .milliseconds(700))
        XCTAssertFalse(banner.exists)
        XCTAssertEqual(account.value as? String, "Online")
        capture("reconnect-return")

        XCTAssertTrue(banner.waitForExistence(timeout: 4))
        XCTAssertEqual(account.value as? String, "Reconnecting")
        capture("reconnect-outage")
        app.buttons["tabMessages"].tap()
        capture("reconnect-messages")
        XCTAssertTrue(app.buttons["tabMessages"].isSelected)
        XCTAssertEqual(banner.label, "Reconnecting…")
        XCTAssertTrue(app.frame.contains(banner.frame))
        app.buttons["newMessage"].tap()
        let warning = app.staticTexts["pickerReconnecting"]
        XCTAssertTrue(warning.waitForExistence(timeout: 5))
        app.buttons["recipient-Ava"].tap()
        let confirm = app.buttons["confirmRecipients"]
        XCTAssertFalse(confirm.isEnabled)
        capture("reconnect-picker")

        try FileManager.default.removeItem(at: down)
        XCTAssertTrue(confirm.wait(for: \.isEnabled, toEqual: true, timeout: 30))
        XCTAssertFalse(warning.exists)
        app.buttons["Cancel"].tap()
        XCTAssertTrue(account.waitForExistence(timeout: 5))
        XCTAssertEqual(account.value as? String, "Online")
        XCTAssertFalse(banner.exists)
        app.buttons["tabChannels"].tap()
        XCTAssertFalse(banner.exists)
    }

    @MainActor
    func testRelaunchRefreshesAndSavesTheSession() throws {
        try launchFresh()
        signIn()

        // Each relaunch swaps the saved access token for a refused one, so
        // resuming must refresh and save the new pair, as after a day away.
        app.terminate()
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launchEnvironment["RIPCORD_STALE_ACCESS_TOKEN"] = "1"
        app.launch()
        XCTAssertTrue(
            app.buttons["channel-General Text"].waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertFalse(app.textFields["identity"].exists)

        // Past the server's 10 s grace window, reusing a spent refresh token
        // revokes the session, so this resume works only if the app saved
        // the refreshed pair.
        app.terminate()
        Thread.sleep(forTimeInterval: 11)
        app.launch()
        XCTAssertTrue(
            app.buttons["channel-General Text"].waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertFalse(app.textFields["identity"].exists)
    }

    @MainActor
    func testSignOutEverywhereRequiresConfirmationAndClearsKeychain() throws {
        try launchFresh()
        signIn()
        app.buttons["tabYou"].tap()
        let revoke = app.buttons["signOutEverywhere"]
        XCTAssertTrue(revoke.waitForExistence(timeout: 5))
        revoke.tap()
        let confirm = app.buttons["Sign out on all devices"]
        XCTAssertTrue(confirm.waitForExistence(timeout: 5))
        capture("sign-out-everywhere")
        confirm.tap()
        XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 10))
        app.terminate()
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launch()
        XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 15))
    }

    @MainActor
    func testSignOutReturnsToSignInAndForgetsTheSession() throws {
        try launchFresh()
        signIn()

        app.buttons["serverMenu"].tap()
        let signOut = app.buttons["signOut"]
        XCTAssertTrue(signOut.waitForExistence(timeout: 5))
        signOut.tap()
        XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 10))

        // The saved session is gone, so a relaunch asks to sign in again.
        app.terminate()
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launch()
        XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["channel-General Text"].exists)
    }
}
