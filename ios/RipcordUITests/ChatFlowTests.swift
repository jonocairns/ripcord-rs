import XCTest

/// The chat: sending, live messages from another member, editing and
/// deleting, catching up after a reconnect, and unread counts.
final class ChatFlowTests: RipcordUITestCase {
    private func unique(_ text: String) -> String {
        "\(text) \(UUID().uuidString.prefix(8).lowercased())"
    }

    @MainActor
    func testLiveConversationAndCorrectingMyReply() async throws {
        let peer = try await Peer.connect()
        try launchFresh()
        signIn()
        openChannel("General Text")

        let theirs = unique("hello from Sam")
        try await peer.send(theirs, in: "General Text")
        let live = message(containing: theirs)
        XCTAssertTrue(live.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(live.label.hasPrefix("Sam,"), live.label)
        try await peer.signalTyping(in: "General Text")
        let typing = app.staticTexts["typingIndicator"]
        XCTAssertTrue(typing.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(typing.label, "Sam is typing…")
        capture("typing")

        let original = unique("typo")
        let sendButton = app.buttons["sendMessage"]
        XCTAssertFalse(sendButton.exists)
        composer.tap()
        composer.typeText(" ")
        XCTAssertFalse(sendButton.exists)
        composer.typeText(original)
        XCTAssertTrue(sendButton.waitForExistence(timeout: 5))
        XCTAssertGreaterThanOrEqual(sendButton.frame.width, 44)
        XCTAssertGreaterThanOrEqual(sendButton.frame.height, 44)
        for _ in 0..<40 {
            if try peer.heardOthersTyping(in: "General Text") { break }
            try await Task.sleep(for: .milliseconds(250))
        }
        XCTAssertTrue(try peer.heardOthersTyping(in: "General Text"), "Sam heard no typing from the app")
        sendButton.tap()
        let row = message(containing: original)
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        XCTAssertTrue(sendButton.waitForNonExistence(timeout: 5))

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
        XCTAssertTrue(typing.waitForNonExistence(timeout: 15), app.debugDescription)

        edited.press(forDuration: 1)
        let delete = app.buttons["Delete"]
        XCTAssertTrue(delete.waitForExistence(timeout: 5), app.debugDescription)
        delete.tap()
        XCTAssertTrue(app.staticTexts["Delete this message?"].waitForExistence(timeout: 5))
        app.buttons["Delete"].firstMatch.tap()
        XCTAssertTrue(edited.waitForNonExistence(timeout: 10), app.debugDescription)
    }

    /// Members may read #announcements but not post there.
    @MainActor
    func testBrowsingChannelsShowsMembersAndLoadsOlderHistory() async throws {
        let peer = try await Peer.connect()
        defer { peer.client.close() }
        try launchFresh()
        signIn()
        app.buttons["channel-announcements"].tap()
        XCTAssertTrue(
            message(containing: "Announcements land here").waitForExistence(timeout: 10),
            app.debugDescription)
        XCTAssertTrue(app.descendants(matching: .any)["readOnly"].exists, app.debugDescription)
        XCTAssertFalse(composer.exists)
        let topic = "News from the team"
        XCTAssertEqual(app.descendants(matching: .any)["chatTitle"].value as? String, topic)
        app.buttons["showMembers"].tap()
        XCTAssertTrue(app.staticTexts[topic].waitForExistence(timeout: 5))
        func member(_ name: String) -> XCUIElement {
            app.descendants(matching: .any).matching(identifier: "member-\(name)").firstMatch
        }
        XCTAssertTrue(member("Sam").waitForExistence(timeout: 10))
        XCTAssertEqual(member("Sam").label, "Sam, online")
        XCTAssertEqual(member("Tone").label, "Tone, away")
        XCTAssertEqual(member("Ava").label, "Ava, offline")
        for heading in ["Online — ", "Away — ", "Offline — "] {
            XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", heading))
                .firstMatch.exists, heading)
        }
        capture("members")
        app.buttons["closeMembers"].tap()
        XCTAssertTrue(member("Sam").waitForNonExistence(timeout: 5))
        app.navigationBars.buttons.firstMatch.tap()

        // ChatSessionTests checks all three pages in order. Exercise the channel's
        // actual scroll trigger and jump target here.
        openChannel("history")
        let latest = message(containing: "History message 120")
        XCTAssertTrue(latest.exists)
        let start = app.descendants(matching: .any)["chatStart"]
        for _ in 0..<30 where !start.exists {
            app.scrollViews.firstMatch.swipeDown(velocity: .fast)
        }
        XCTAssertTrue(start.waitForExistence(timeout: 5), app.debugDescription)
        let jump = app.buttons["jumpToLatest"]
        XCTAssertTrue(jump.waitForExistence(timeout: 5))
        jump.tap()
        XCTAssertTrue(jump.waitForNonExistence(timeout: 5))
        await waitUntil(latest, NSPredicate(format: "isHittable == true"), timeout: 5)
    }

    @MainActor
    func testChannelListFollowsVoiceAccessAndReconnect() async throws {
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"))
        let identity = "ios-rooms-\(UUID().uuidString.prefix(8).lowercased())"
        signIn(identity)
        let observer = try await Peer.connect(identity: identity).client
        let control = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
        let flag = control.appendingPathComponent("stage-speaker")
        let down = control.appendingPathComponent("proxy-down")
        defer {
            try? FileManager.default.removeItem(at: down)
            try? FileManager.default.removeItem(at: flag)
            observer.close()
        }
        let stage = app.buttons["channel-stage"]
        stage.tap()
        XCTAssertTrue(app.buttons["joinVoice"].waitForExistence(timeout: 5))
        try Data("\(observer.state().me.id) no-join".utf8).write(to: flag, options: .atomic)
        XCTAssertTrue(app.buttons["serverMenu"].waitForExistence(timeout: 10))
        XCTAssertFalse(stage.exists)
        XCTAssertTrue(app.staticTexts["Staff"].exists)
        XCTAssertTrue(app.buttons["channel-announcements"].exists)
        XCTAssertFalse(app.buttons["channel-moderators"].exists)
        capture("channels-read-only")

        // The direct connection sees Join restored while the app misses the event.
        try Data().write(to: down)
        XCTAssertTrue(app.descendants(matching: .any)["reconnecting"].waitForExistence(timeout: 10))
        let id = try XCTUnwrap(observer.state().channels.first { $0.name == "stage" }?.id)
        XCTAssertFalse(observer.hasChannelPermission(channelId: id, permission: .joinVoiceChannels))
        try FileManager.default.removeItem(at: flag)
        for _ in 0..<100 where !observer.hasChannelPermission(channelId: id, permission: .joinVoiceChannels) {
            try await Task.sleep(for: .milliseconds(50))
        }
        XCTAssertTrue(observer.hasChannelPermission(channelId: id, permission: .joinVoiceChannels))
        try FileManager.default.removeItem(at: down)
        XCTAssertTrue(stage.waitForExistence(timeout: 30))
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
        composer.tap()
        composer.typeText("Draft")
        let send = app.buttons["sendMessage"]
        XCTAssertTrue(send.isEnabled)

        let down = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
            .appendingPathComponent("proxy-down")
        try Data().write(to: down)
        addTeardownBlock { try? FileManager.default.removeItem(at: down) }
        let reconnecting = app.descendants(matching: .any)["chatReconnecting"]
        XCTAssertTrue(send.wait(for: \.isEnabled, toEqual: false, timeout: 5))
        XCTAssertFalse(reconnecting.exists)
        XCTAssertTrue(reconnecting.waitForExistence(timeout: 4), app.debugDescription)
        capture("reconnect-chat")

        let missed = unique("sent while you were away")
        try await peer.send(missed, in: "General Text")
        try FileManager.default.removeItem(at: down)
        XCTAssertTrue(message(containing: missed).waitForExistence(timeout: 30), app.debugDescription)
        XCTAssertFalse(reconnecting.exists)
        XCTAssertTrue(send.isEnabled)
        capture("reconnect-recovered")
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
        XCTAssertEqual(message(containing: "@Olive could you").value as? String, "Mentions you")
        app.buttons["dismissKeyboard"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        // Lets the history settle at the latest message.
        try await Task.sleep(for: .seconds(1))
        capture("chat")
    }
}
