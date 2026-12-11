import XCTest

/// Drives the app against the live server that rust/scripts/e2e-ios.sh starts
/// and names in `RIPCORD_SERVER_URL`. Each test signs in a new user.
final class SessionFlowTests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() {
        continueAfterFailure = false
    }

    /// Launches the app against the test server with no saved session.
    @MainActor
    private func launchFresh() throws {
        let url = try XCTUnwrap(
            ProcessInfo.processInfo.environment["RIPCORD_SERVER_URL"],
            "run through rust/scripts/e2e-ios.sh, which passes the server URL")
        app = XCUIApplication()
        app.launchEnvironment["RIPCORD_SERVER_URL"] = url
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = "1"
        app.launch()
    }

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
        capture("channel-list")

        app.buttons["channel-General Text"].tap()
        XCTAssertTrue(app.staticTexts["chatPlaceholder"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.navigationBars["#General Text"].exists)
        capture("chat-placeholder")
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

    /// Registers a new user through the form and waits for the channel list.
    @MainActor
    private func signIn() {
        let identity = "ios-ui-\(UUID().uuidString.prefix(8).lowercased())"
        let identityField = app.textFields["identity"]
        XCTAssertTrue(identityField.waitForExistence(timeout: 15))
        identityField.tap()
        identityField.typeText(identity)
        let password = app.secureTextFields["password"]
        password.tap()
        password.typeText("\(identity)-password\n")
        XCTAssertTrue(
            app.buttons["channel-General Text"].waitForExistence(timeout: 20), app.debugDescription)
    }

    /// Saves a simulator screenshot as `<name>.png` in
    /// `RIPCORD_SCREENSHOT_DIR` when set, and attaches it to the result.
    @MainActor
    private func capture(_ name: String) {
        let screenshot = XCUIScreen.main.screenshot()
        let attachment = XCTAttachment(screenshot: screenshot)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        if let dir = ProcessInfo.processInfo.environment["RIPCORD_SCREENSHOT_DIR"], !dir.isEmpty {
            let url = URL(fileURLWithPath: dir).appendingPathComponent("\(name).png")
            do {
                try FileManager.default.createDirectory(
                    at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                try screenshot.pngRepresentation.write(to: url)
            } catch {
                XCTFail("saving \(url.path) failed: \(error)")
            }
        }
    }
}
