import XCTest

/// Sign-in, resuming, and signing out. Each test signs in a new user.
final class SessionFlowTests: RipcordUITestCase {
    @MainActor
    func testSignInShowsTheServerAndItsChannels() throws {
        try launchFresh()
        XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 15))
        capture("sign-in")
        signIn()

        XCTAssertTrue(app.navigationBars["ripcord"].exists)
        for name in ["General Text", "General Text 2"] {
            XCTAssertTrue(app.buttons["channel-\(name)"].exists, name)
        }
        for name in ["General Voice", "General Voice 2"] {
            let row = app.descendants(matching: .any)["channel-\(name)"]
            XCTAssertTrue(row.exists, name)
            XCTAssertFalse(app.buttons["channel-\(name)"].exists, "\(name) opens like a text channel")
        }
        XCTAssertTrue(app.staticTexts["Text Channels"].exists)
        XCTAssertTrue(app.staticTexts["Voice Channels"].exists)

        openChannel("General Text")
        XCTAssertTrue(app.descendants(matching: .any)["chatTitle"].exists)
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
