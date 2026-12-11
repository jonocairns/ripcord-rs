import XCTest

/// The chat: sending, live messages from another member, editing and
/// deleting, catching up after a reconnect, and unread counts.
final class ChatFlowTests: RipcordUITestCase {
    private func unique(_ text: String) -> String {
        "\(text) \(UUID().uuidString.prefix(8).lowercased())"
    }

    @MainActor
    func testSentAndLiveMessagesAppear() async throws {
        let peer = try await Peer.connect()
        try launchFresh()
        signIn()
        openChannel("General Text")

        let mine = unique("hello from the app")
        send(mine)
        XCTAssertTrue(message(containing: mine).waitForExistence(timeout: 10), app.debugDescription)

        let theirs = unique("hello from Sam")
        try await peer.send(theirs, in: "General Text")
        let live = message(containing: theirs)
        XCTAssertTrue(live.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(live.label.hasPrefix("Sam,"), live.label)
    }

    @MainActor
    func testOwnMessagesCanBeEditedAndDeleted() throws {
        try launchFresh()
        signIn()
        openChannel("General Text")
        let original = unique("typo")
        send(original)
        let row = message(containing: original)
        XCTAssertTrue(row.waitForExistence(timeout: 10))

        row.press(forDuration: 1)
        let edit = app.buttons["Edit"]
        XCTAssertTrue(edit.waitForExistence(timeout: 5), app.debugDescription)
        edit.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        // The draft holds the message with the cursor at its end.
        app.typeText(" fixed")
        app.buttons["sendMessage"].tap()
        let edited = message(containing: "\(original) fixed")
        XCTAssertTrue(edited.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(edited.label.hasSuffix("edited"), edited.label)

        edited.press(forDuration: 1)
        let delete = app.buttons["Delete"]
        XCTAssertTrue(delete.waitForExistence(timeout: 5), app.debugDescription)
        delete.tap()
        XCTAssertTrue(app.staticTexts["Delete this message?"].waitForExistence(timeout: 5))
        app.buttons["Delete"].firstMatch.tap()
        XCTAssertTrue(edited.waitForNonExistence(timeout: 10), app.debugDescription)
    }

    /// The fixture's proxy cuts the app off while the peer, connected
    /// directly, posts. The server does not replay events, so the message
    /// shows only if the open chat reloads after reconnecting.
    @MainActor
    func testOpenChannelCatchesUpAfterReconnect() async throws {
        let peer = try await Peer.connect()
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"))
        signIn()
        openChannel("General Text")

        let down = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
            .appendingPathComponent("proxy-down")
        try Data().write(to: down)
        addTeardownBlock { try? FileManager.default.removeItem(at: down) }
        let reconnecting = app.descendants(matching: .any)["chatReconnecting"]
        XCTAssertTrue(reconnecting.waitForExistence(timeout: 10), app.debugDescription)

        let missed = unique("sent while you were away")
        try await peer.send(missed, in: "General Text")
        try FileManager.default.removeItem(at: down)
        XCTAssertTrue(message(containing: missed).waitForExistence(timeout: 30), app.debugDescription)
        XCTAssertFalse(reconnecting.exists)
    }

    /// Signs in as the fixture's Owner, who also sees the private channel in
    /// the second category, and takes the README screenshots.
    @MainActor
    func testOwnerSeesPrivateChannelsAndUnreadCounts() async throws {
        let peer = try await Peer.connect()
        try launchFresh()
        signIn(try fixture("RIPCORD_OWNER_IDENTITY"), password: try fixture("RIPCORD_OWNER_PASSWORD"))
        XCTAssertTrue(app.staticTexts["Staff"].exists)
        let moderators = app.buttons["channel-moderators"]
        XCTAssertTrue(moderators.exists, app.debugDescription)
        XCTAssertTrue(moderators.label.contains("Private"), moderators.label)

        // Opening a channel marks it read, which clears its badge.
        let general = app.buttons["channel-General Text 2"]
        for name in ["General Text", "General Text 2"] {
            openChannel(name)
            app.navigationBars.buttons.element(boundBy: 0).tap()
            await waitUntil(
                app.buttons["channel-\(name)"], NSPredicate(format: "NOT (label CONTAINS 'unread')"))
        }
        capture("channel-list")

        let owner = try peer.userId(named: "Olive")
        for text in [
            "Morning! Is the **release** still on for Friday?",
            "I pushed the fix for the login timeout in `client.rs`.",
            "<@\(owner)> could you look at it when you're back?",
        ] {
            try await peer.send(text, in: "General Text 2")
        }
        await waitUntil(general, NSPredicate(format: "label CONTAINS '3 unread'"))
        capture("channel-list-unread")

        openChannel("General Text 2")
        send("Yes, Friday works. ~~Thursday~~ was too tight.")
        XCTAssertTrue(message(containing: "Friday works").waitForExistence(timeout: 10))
        try await peer.send("Great, I'll write the *release notes* 🎉", in: "General Text 2")
        XCTAssertTrue(message(containing: "release notes").waitForExistence(timeout: 10))
        XCTAssertTrue(message(containing: "@Olive could you").exists, app.debugDescription)
        app.buttons["dismissKeyboard"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        // Lets the history settle at the latest message.
        try await Task.sleep(for: .seconds(1))
        capture("chat")
    }
}
