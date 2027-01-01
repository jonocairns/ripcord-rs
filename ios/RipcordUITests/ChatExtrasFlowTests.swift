import XCTest

/// Reactions, attachments and photo uploads. The fixture's #gallery holds
/// Sam's post with an image, a recording and a text file.
final class ChatExtrasFlowTests: RipcordUITestCase {
    @MainActor
    private func element(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: identifier).firstMatch
    }

    @MainActor
    private func waitForLabel(_ element: XCUIElement, _ label: String) async {
        await waitUntil(element, NSPredicate(format: "label == %@", label), timeout: 10)
    }

    @MainActor
    func testGalleryShowsAttachmentsAndReactions() async throws {
        try launchFresh()
        signIn()
        openChannel("gallery")
        let post = message(containing: "The new logo")
        XCTAssertTrue(post.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(post.label.hasPrefix("Sam,"), post.label)

        let file = element("attachment-release-notes.txt")
        XCTAssertTrue(file.waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertTrue(file.label.contains("release-notes.txt"), file.label)
        XCTAssertTrue(file.label.contains("bytes"), file.label)
        let thumbsUp = app.buttons["reaction-👍"]
        XCTAssertEqual(thumbsUp.label, "👍, 2")
        XCTAssertEqual(app.buttons["reaction-🎉"].label, "🎉, 1")
        XCTAssertEqual(app.buttons["reaction-:cat:"].label, ":cat:, 1")
        XCTAssertFalse(thumbsUp.isSelected)
        let target = thumbsUp.frame
        XCTAssertGreaterThanOrEqual(target.width, 44)
        XCTAssertGreaterThanOrEqual(target.height, 44)

        thumbsUp.tap()
        await waitForLabel(thumbsUp, "👍, 3")
        XCTAssertTrue(thumbsUp.isSelected)
        thumbsUp.tap()
        await waitForLabel(thumbsUp, "👍, 2")
        XCTAssertFalse(thumbsUp.isSelected)

        post.press(forDuration: 1)
        let add = app.buttons["Add Reaction"]
        // Copy Text stays in the menu without reaction permission. An open menu covers the row.
        XCTAssertTrue(
            add.waitForExistence(timeout: 5),
            "No Add Reaction after 5s: copyText=\(app.buttons["Copy Text"].exists) "
                + "thumbEnabled=\(thumbsUp.exists ? String(thumbsUp.isEnabled) : "absent") "
                + "rowHittable=\(post.exists ? String(post.isHittable) : "absent")")
        add.tap()
        let cat = app.buttons["pick-:cat:"]
        XCTAssertTrue(cat.waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertTrue(app.buttons["pick-👍"].exists)
        cat.tap()
        let catChip = app.buttons["reaction-:cat:"]
        await waitForLabel(catChip, ":cat:, 2")
        XCTAssertTrue(catChip.isSelected)

        catChip.tap()
        await waitForLabel(catChip, ":cat:, 1")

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

    /// Picks a photo from the simulator's library, removes it, picks one
    /// again, and sends it without text. Each upload starts with an access
    /// token the server refuses, so it succeeds only by refreshing the
    /// tokens and retrying.
    @MainActor
    func testPickedPhotoIsSentAsAnAttachment() async throws {
        try launchFresh(environment: ["RIPCORD_REFUSE_UPLOAD_TOKEN": "1"])
        signIn()
        openChannel("General Text")
        let pending = element("pendingFile")
        let send = app.buttons["sendMessage"]

        pickPhoto()
        XCTAssertTrue(pending.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        app.buttons["removePending"].tap()
        XCTAssertTrue(pending.waitForNonExistence(timeout: 5))
        XCTAssertTrue(send.waitForNonExistence(timeout: 5))

        pickPhoto()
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

    @MainActor
    private func pickPhoto() {
        app.buttons["attachPhoto"].tap()
        let photo = app.images.matching(NSPredicate(format: "label BEGINSWITH 'Photo'")).firstMatch
        // The system picker can spend tens of seconds loading its library before the grid slides in.
        XCTAssertTrue(photo.wait(for: \.isHittable, toEqual: true, timeout: 45), app.debugDescription)
        photo.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
    }
}
