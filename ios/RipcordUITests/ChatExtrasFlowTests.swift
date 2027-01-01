import XCTest

/// Attachments and photo uploads. The fixture's #gallery holds
/// Sam's post with an image, a recording and a text file.
final class ChatExtrasFlowTests: RipcordUITestCase {
    @MainActor
    private func element(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: identifier).firstMatch
    }

    @MainActor
    func testOpenAnotherMembersImageRecordingAndFile() async throws {
        try launchFresh()
        signIn()
        openChannel("gallery")
        let post = message(containing: "The new logo")
        XCTAssertTrue(post.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(post.label.hasPrefix("Sam,"), post.label)

        let file = element("attachment-release-notes.txt")
        XCTAssertTrue(file.waitForExistence(timeout: 5), app.debugDescription)
        let target = app.buttons["reaction-👍"].frame
        XCTAssertGreaterThanOrEqual(target.width, 44)
        XCTAssertGreaterThanOrEqual(target.height, 44)
        let image = app.buttons["attachment-ripcord-logo.png"]
        XCTAssertTrue(image.exists, app.debugDescription)
        capture("chat-reactions-attachments")
        image.tap()
        XCTAssertTrue(app.images["fullImage"].waitForExistence(timeout: 10), app.debugDescription)
        capture("attachment-image")
        app.buttons["closeImage"].tap()
        XCTAssertTrue(app.images["fullImage"].waitForNonExistence(timeout: 5))

        element("attachment-recording.wav").tap()
        let close = app.buttons["closePlayer"]
        XCTAssertTrue(close.waitForExistence(timeout: 10), app.debugDescription)
        try await Task.sleep(for: .seconds(4))
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        XCTAssertTrue(app.sliders.firstMatch.waitForExistence(timeout: 5), app.debugDescription)
        capture("attachment-playback")
        close.tap()
        XCTAssertTrue(close.waitForNonExistence(timeout: 5))

        file.tap()
        // Quick Look can show its toolbar for over 10s on a cold simulator before rendering the file.
        XCTAssertTrue(app.textViews["Ripcord release notes"].waitForExistence(timeout: 20), app.debugDescription)
        capture("file-preview")
    }

    /// Uploading a photo with a refused token must refresh the saved session.
    @MainActor
    func testPickedPhotoIsSentAsAnAttachment() async throws {
        try launchFresh(environment: ["RIPCORD_REFUSE_UPLOAD_TOKEN": "1"])
        signIn()
        openChannel("General Text")
        let pending = element("pendingFile")
        let send = app.buttons["sendMessage"]

        app.buttons["attachPhoto"].tap()
        let photo = app.images.matching(NSPredicate(format: "label BEGINSWITH 'Photo'")).firstMatch
        // The system picker can spend tens of seconds loading its library before the grid slides in.
        XCTAssertTrue(photo.wait(for: \.isHittable, toEqual: true, timeout: 45), app.debugDescription)
        photo.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        // Leave as soon as the picker returns. The upload (or its result)
        // belongs to General Text, never the direct draft opened next.
        app.navigationBars.buttons.firstMatch.tap()
        app.buttons["tabMessages"].tap()
        app.buttons["newMessage"].tap()
        XCTAssertTrue(app.buttons["recipient-Ava"].waitForExistence(timeout: 10))
        app.buttons["recipient-Ava"].tap()
        app.buttons["confirmRecipients"].tap()
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertFalse(pending.exists)
        XCTAssertFalse(app.buttons["attachPhoto"].exists)
        app.navigationBars.buttons.firstMatch.tap()
        app.buttons["tabChannels"].tap()
        openChannel("General Text")
        XCTAssertTrue(pending.waitForExistence(timeout: 20), app.debugDescription)
        await waitUntil(send, NSPredicate(format: "isEnabled == true"), timeout: 20)
        send.tap()
        XCTAssertTrue(pending.waitForNonExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(
            app.buttons["attachment-photo.jpg"].waitForExistence(timeout: 10), app.debugDescription)

        // Refresh tokens work once, so the saved session resumes only if the
        // Keychain holds the pair the upload refreshed.
        app.terminate()
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = nil
        app.launchEnvironment["RIPCORD_REFUSE_UPLOAD_TOKEN"] = nil
        app.launch()
        XCTAssertTrue(
            app.buttons["channel-General Text"].waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertFalse(app.textFields["identity"].exists)
    }
}
