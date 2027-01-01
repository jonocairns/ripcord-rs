import XCTest

/// Native scrolling, recovering an open conversation and seeing new activity.
final class ChatFlowTests: RipcordUITestCase {
    private func unique(_ text: String) -> String {
        "\(text) \(UUID().uuidString.prefix(8).lowercased())"
    }

    @MainActor
    func testReadBackToTheStartAndJumpToTheLatestMessage() async throws {
        try launchFresh()
        signIn()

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
        defer { peer.client.close() }
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"))
        signIn()
        openChannel("General Text")
        try await peer.signalTyping(in: "General Text")
        let typing = app.staticTexts["typingIndicator"]
        XCTAssertTrue(typing.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(typing.label, "Sam is typing…")
        capture("typing")
        composer.tap()
        let reply = unique("My reply")
        composer.typeText(reply)
        let send = app.buttons["sendMessage"]
        XCTAssertTrue(send.isEnabled)
        XCTAssertGreaterThanOrEqual(min(send.frame.width, send.frame.height), 44)
        for _ in 0..<40 {
            if try peer.heardOthersTyping(in: "General Text") { break }
            try await Task.sleep(for: .milliseconds(250))
        }
        XCTAssertTrue(try peer.heardOthersTyping(in: "General Text"))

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
        XCTAssertEqual(composer.value as? String, reply)
        capture("reconnect-recovered")
        send.tap()
        let row = message(containing: reply)
        XCTAssertTrue(row.waitForExistence(timeout: 10))

        // Editing from the native menu must focus the composer at the end.
        if app.keyboards.firstMatch.exists { app.buttons["dismissKeyboard"].tap() }
        row.press(forDuration: 1)
        app.buttons["Edit"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        app.typeText(" revised")
        send.tap()
        let edited = message(containing: "\(reply) revised")
        XCTAssertTrue(edited.waitForExistence(timeout: 10))
        let id = try XCTUnwrap(peer.client.state().channels.first { $0.name == "General Text" }?.id)
        let history = try await peer.client.listMessages(channelId: id, before: nil, limit: nil)
        let replies = history.messages.filter { $0.content.hasPrefix(reply) }
        XCTAssertEqual(replies.map(\.content), ["\(reply) revised"])
        let post = try XCTUnwrap(replies.first)
        XCTAssertNotNil(post.updatedAt)

        edited.press(forDuration: 1)
        app.buttons["Delete"].tap()
        XCTAssertTrue(app.staticTexts["Delete this message?"].waitForExistence(timeout: 5))
        let pending = try await peer.client.listMessages(channelId: id, before: nil, limit: nil)
        XCTAssertTrue(pending.messages.contains { $0.id == post.id })
        app.buttons["Delete"].firstMatch.tap()
        XCTAssertTrue(edited.waitForNonExistence(timeout: 10))
        let after = try await peer.client.listMessages(channelId: id, before: nil, limit: nil)
        XCTAssertFalse(after.messages.contains { $0.id == post.id })
        XCTAssertTrue(after.messages.contains { $0.content == missed })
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
        openChannel("General Text 2")
        app.navigationBars.buttons.firstMatch.tap()
        await waitUntil(general, NSPredicate(format: "NOT (label CONTAINS 'unread')"))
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
        XCTAssertTrue(general.label.contains("@Olive could you look at it"))
        capture("channel-list-unread")
        let appearance = XCUIDevice.shared.appearance
        XCUIDevice.shared.appearance = appearance == .dark ? .light : .dark
        // UIKit changes the status bar before it crossfades the app's surfaces.
        try await Task.sleep(for: .seconds(1))
        XCTAssertTrue(app.buttons["serverMenu"].isHittable)
        capture("channel-list-unread-alternate")
        XCUIDevice.shared.appearance = appearance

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
