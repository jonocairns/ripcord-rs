import CoreImage
import CryptoKit
import XCTest

/// Sign-in, resuming, and signing out. Each test signs in a new user.
final class SessionFlowTests: RipcordUITestCase {
    @MainActor
    func testPublicNameFollowsUsernameUntilEdited() throws {
        try launchFresh()
        let create = app.segmentedControls.buttons["Create account"]
        XCTAssertTrue(create.waitForExistence(timeout: 15))
        XCTAssertFalse(app.textFields["displayName"].exists)
        create.tap()
        let username = app.textFields["identity"]
        let display = app.textFields["displayName"]
        username.tap()
        if !app.keyboards.firstMatch.waitForExistence(timeout: 3) { username.tap() }
        let phone = "021-555-0199"
        username.typeText(phone)
        XCTAssertEqual(display.value as? String, "RipcordUser")
        username.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: phone.count))
        username.typeText("Tess")
        XCTAssertEqual(display.value as? String, "Tess")
        capture("create-account")
        username.typeText("@example.org")
        XCTAssertEqual(display.value as? String, "RipcordUser")
        capture("create-account-private")
        display.tap()
        display.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: "RipcordUser".count) + "River Song")
        username.tap()
        username.typeText("s")
        XCTAssertEqual(display.value as? String, "River Song")
    }

    @MainActor
    func testSignInShowsTheServerAndItsChannels() throws {
        try launchFresh()
        XCTAssertTrue(app.textFields["identity"].waitForExistence(timeout: 15))
        XCTAssertTrue(app.staticTexts["trustNotice"].label.contains("including DMs"))
        capture("sign-in")
        signIn()

        XCTAssertEqual(app.buttons["serverMenu"].label, "Weekend Warriors United")
        XCTAssertTrue(app.buttons["serverMenu"].isHittable)
        XCTAssertTrue(app.buttons["showMembers"].isHittable)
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
    func testTwoFactorSetupKeepsContextUntilCodesAreSaved() throws {
        let identity = "ios-2fa-\(UUID().uuidString.prefix(8).lowercased())"
        try launchFresh()
        signIn(identity)
        app.buttons["tabYou"].tap()
        let link = app.buttons["twoFactor"]
        link.tap()
        let password = app.secureTextFields["Current password"]
        XCTAssertTrue(password.waitForExistence(timeout: 5))
        let next = app.buttons["Continue"]
        XCTAssertFalse(next.isEnabled)
        let warning = app.staticTexts["Changing two-factor sign-in ends calls and signs out other devices."]
        XCTAssertTrue(warning.exists)
        checkSteps(current: 1)
        capture("two-factor-start")
        password.tap()
        password.typeText(identity)
        XCTAssertTrue(app.keyboards.firstMatch.exists)
        XCTAssertTrue(next.isEnabled)
        capture("two-factor-typing")
        next.tap()
        let error = app.descendants(matching: .any)["twoFactorError"]
        XCTAssertTrue(error.waitForExistence(timeout: 5))
        capture("two-factor-password-error")
        password.tap()
        password.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: identity.count))
        password.typeText("\(identity)-password\n")

        let key = app.descendants(matching: .any)["authenticatorKey"]
        XCTAssertTrue(key.waitForExistence(timeout: 10))
        XCTAssertFalse(password.exists)
        XCTAssertTrue(warning.exists)
        checkSteps(current: 2)
        let qr = app.images["Authenticator QR code"]
        XCTAssertTrue(qr.isHittable)
        let scanner = try XCTUnwrap(CIDetector(ofType: CIDetectorTypeQRCode, context: nil))
        let image = try XCTUnwrap(CIImage(data: qr.screenshot().pngRepresentation))
        let uri = try XCTUnwrap((scanner.features(in: image).first as? CIQRCodeFeature)?.messageString)
        XCTAssertTrue(uri.hasPrefix("otpauth://totp/"))
        let secret = URLComponents(string: uri)?.queryItems?.first { $0.name == "secret" }?.value
        XCTAssertTrue(secret == key.label)
        app.buttons["Copy key"].tap()
        XCTAssertTrue(app.buttons["Copied"].waitForExistence(timeout: 2))
        let code = app.secureTextFields["Authenticator code"]
        let enable = app.buttons["Turn on two-factor sign-in"]
        XCTAssertFalse(enable.isEnabled)
        code.tap()
        code.typeText("1")
        enable.tap()
        XCTAssertTrue(error.waitForExistence(timeout: 5))
        checkSteps(current: 2)
        XCTAssertFalse(app.buttons["I saved my codes"].exists)
        code.tap()
        code.typeText(XCUIKeyboardKey.delete.rawValue)
        let setupKey = key.label
        let confirmedAt = Date()
        code.typeText(try authenticatorCode(setupKey, at: confirmedAt))
        enable.tap()

        let codes = app.descendants(matching: .any)["recoveryCodes"]
        XCTAssertTrue(codes.waitForExistence(timeout: 10))
        XCTAssertFalse(key.exists)
        XCTAssertFalse(code.exists)
        checkSteps(current: 3)
        let original = codes.label
        checkRecoveryActions(codes)
        XCTAssertTrue(link.waitForExistence(timeout: 5))
        link.tap()
        XCTAssertTrue(app.buttons["Replace recovery codes"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Turn off two-factor sign-in"].exists)
        password.tap()
        password.typeText("\(identity)-password")
        code.tap()
        // A used code can't be replayed. The server accepts one step of clock skew.
        code.typeText(try authenticatorCode(setupKey, at: confirmedAt.addingTimeInterval(30)))
        app.buttons["Replace recovery codes"].tap()
        XCTAssertTrue(codes.waitForExistence(timeout: 10))
        XCTAssertTrue(codes.label != original)
        checkRecoveryActions(codes)
        XCTAssertTrue(link.waitForExistence(timeout: 5))
    }

    @MainActor
    private func checkRecoveryActions(_ codes: XCUIElement) {
        XCTAssertEqual(codes.label.split(separator: "\n").count, 8)
        XCTAssertFalse(app.navigationBars.buttons.firstMatch.exists)
        app.buttons["Copy all"].tap()
        XCTAssertTrue(app.buttons["Copied"].waitForExistence(timeout: 2))
        XCTAssertTrue(app.buttons["Save to Files"].isEnabled)
        app.buttons["I saved my codes"].tap()
    }

    @MainActor
    private func checkSteps(current: Int) {
        for number in 1...3 {
            let step = app.staticTexts["setupStep\(number)"]
            XCTAssertTrue(step.exists)
            if number <= current {
                XCTAssertEqual(step.value as? String, number == current ? "Current" : "Completed")
            }
        }
    }

    // Act as an authenticator for the disposable account, using the displayed
    // Base32 key. Never write the key or the recovery codes to a test attachment.
    private func authenticatorCode(_ key: String, at date: Date) throws -> String {
        let alphabet = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567")
        var bytes = Data()
        var bits = 0, buffer = 0
        for character in key {
            buffer = (buffer << 5) | (try XCTUnwrap(alphabet.firstIndex(of: character)))
            bits += 5
            if bits >= 8 {
                bits -= 8
                bytes.append(UInt8(truncatingIfNeeded: buffer >> bits))
            }
        }
        var counter = (UInt64(date.timeIntervalSince1970) / 30).bigEndian
        let digest = withUnsafeBytes(of: &counter) {
            Array(HMAC<Insecure.SHA1>.authenticationCode(for: Data($0), using: SymmetricKey(data: bytes)))
        }
        let offset = Int(digest[19] & 15)
        let value = digest[offset..<(offset + 4)].reduce(0) { ($0 << 8) | Int($1) }
        return String(format: "%06d", (value & 0x7fff_ffff) % 1_000_000)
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
        let retry = app.buttons["Try again"]
        XCTAssertTrue(retry.wait(for: \.isHittable, toEqual: true, timeout: 20))
        XCTAssertTrue(app.buttons["Sign out"].isHittable)
        capture("offline")
        try FileManager.default.removeItem(at: down)
        // Give the one automatic retry (after 3s) priority. It may have already run while offline.
        let channel = app.buttons["channel-General Text"]
        if !channel.waitForExistence(timeout: 5), retry.isHittable { retry.tap() }
        XCTAssertTrue(channel.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertTrue(app.buttons["tabChannels"].isSelected)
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
