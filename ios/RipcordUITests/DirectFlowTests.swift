import XCTest

/// Drive the app, a second session of the same account and an independent
/// peer through the same Rust client that desktop uses.
final class DirectFlowTests: RipcordUITestCase {
    private let identity = "ios-dm-\(UUID().uuidString.prefix(8).lowercased())"

    @MainActor
    private func tap(_ id: String) {
        let button = app.buttons[id]
        XCTAssertTrue(button.waitForExistence(timeout: 10), app.debugDescription)
        button.tap()
    }

    @MainActor
    private func back() {
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["newMessage"].waitForExistence(timeout: 10))
    }

    @MainActor
    private func waitForState(_ client: Client, _ matches: (ClientState) -> Bool) async throws {
        for _ in 0..<100 {
            if matches(client.state()) { return }
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTFail("The second client did not receive the expected state change")
    }

    @MainActor
    func testFirstSendFromMemberRetryAndReply() async throws {
        let otherDevice = try await Peer.connect(identity: identity).client
        let me = otherDevice.state().me.id
        let sam = try await Peer.connect().client
        try launchFresh()
        signIn(identity)
        openChannel("General Text")
        composer.tap()
        composer.typeText("For everyone")
        tap("showMembers")
        tap("messageMember-Sam")
        let title = app.descendants(matching: .any)["chatTitle"]
        await waitUntil(title, NSPredicate(format: "label CONTAINS 'Sam'"))
        XCTAssertFalse(app.buttons["attachPhoto"].exists)
        XCTAssertNotEqual(composer.value as? String, "For everyone")
        composer.tap()
        composer.typeText("Just for you")
        back()
        XCTAssertTrue(otherDevice.state().directs.isEmpty)
        XCTAssertFalse(sam.state().directs.contains { $0.memberIds.contains(me) })
        openChannel("General Text")
        XCTAssertEqual(composer.value as? String, "For everyone")
        back()

        // The recipient's block isn't disclosed to the picker. The failed
        // first send must leave neither a pair nor a lost draft.
        try await sam.setDirectBlock(userId: me, blocked: true)
        tap("newMessage")
        tap("recipient-Sam")
        tap("confirmRecipients")
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "Just for you")
        tap("sendMessage")
        tap("OK")
        XCTAssertEqual(composer.value as? String, "Just for you")
        XCTAssertTrue(otherDevice.state().directs.isEmpty)
        try await sam.setDirectBlock(userId: me, blocked: false)
        tap("sendMessage")
        XCTAssertTrue(message(containing: "Just for you").waitForExistence(timeout: 10))
        try await waitForState(sam) { $0.directs.contains { $0.memberIds.contains(me) } }
        let pair = try XCTUnwrap(sam.state().directs.first { $0.memberIds.contains(me) })
        let history = try await sam.listMessages(channelId: pair.id, before: nil, limit: nil)
        XCTAssertEqual(history.messages.map(\.content), ["Just for you"])
        back()
        let reply = try await sam.sendMessage(channelId: pair.id, content: "Got it!", files: [])
        let row = "direct-\(pair.id)"
        await waitUntil(app.buttons[row], NSPredicate(format: "label CONTAINS '1 unread'"))
        capture("direct-inbox")
        tap(row)
        XCTAssertTrue(message(containing: "Got it!").waitForExistence(timeout: 10))
        try await waitForState(otherDevice) { state in
            state.readStates.contains { $0.channelId == pair.id && $0.lastReadMessageId == reply.id }
        }
        send("Thanks, Sam")
        XCTAssertTrue(message(containing: "Thanks, Sam").waitForExistence(timeout: 10))
        tap("dismissKeyboard")
        capture("direct-chat")
    }

    @MainActor
    func testIncomingFirstMessageKeepsUnsentDraft() async throws {
        let device = try await Peer.connect(identity: identity).client
        let sam = try await Peer.connect().client
        defer {
            device.close()
            sam.close()
        }
        try launchFresh()
        signIn(identity)
        tap("newMessage")
        tap("recipient-Sam")
        tap("confirmRecipients")
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText("My draft")
        _ = try await sam.sendDirect(peerId: device.state().me.id, content: "Sam sent first")
        XCTAssertTrue(message(containing: "Sam sent first").waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "My draft")
    }

    @MainActor
    func testAddPeopleMakesNewGroupRenameBlockAndLeave() async throws {
        let device = try await Peer.connect(identity: identity).client
        let sam = try await Peer.connect().client
        defer { sam.close() }
        let pair = try await sam.sendDirect(peerId: device.state().me.id, content: "Pair history")
        try launchFresh()
        signIn(identity)
        tap("direct-\(pair.channelId)")
        XCTAssertTrue(message(containing: "Pair history").waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText("Pair draft")
        tap("showMembers")
        XCTAssertFalse(app.descendants(matching: .any)["member-Ava"].exists)
        tap("addPeople")
        tap("recipient-Ava")
        let recipients = app.staticTexts["recipients"].label
        XCTAssertTrue(recipients.contains("Ava") && recipients.contains("Sam"))
        capture("direct-group-picker")
        tap("confirmRecipients")
        try await waitForState(device) { $0.directs.contains { $0.kind == .groupDirect } }
        let group = try XCTUnwrap(device.state().directs.first { $0.kind == .groupDirect })
        let title = app.descendants(matching: .any)["chatTitle"]
        await waitUntil(title, NSPredicate(format: "label CONTAINS '3 members'"))
        XCTAssertFalse(message(containing: "Pair history").exists)
        XCTAssertNotEqual(composer.value as? String, "Pair draft")
        XCTAssertFalse(app.buttons["attachPhoto"].exists)
        tap("showMembers")
        tap("Rename group")
        app.alerts.textFields.firstMatch.tap()
        app.alerts.textFields.firstMatch.typeText("Friday plans")
        tap("Save")
        tap("block-Sam")
        tap("Block member")
        XCTAssertTrue(app.buttons["unblock-Sam"].waitForExistence(timeout: 10))
        tap("closeMembers")
        await waitUntil(title, NSPredicate(format: "label CONTAINS 'Friday plans'"))
        send("An existing group still works")
        XCTAssertTrue(message(containing: "still works").waitForExistence(timeout: 10))
        tap("dismissKeyboard")
        capture("direct-group")
        back()
        tap("direct-\(pair.channelId)")
        XCTAssertTrue(app.descendants(matching: .any)["readOnly"].waitForExistence(timeout: 10))
        tap("showMembers")
        tap("addPeople")
        tap("recipient-Ava")
        XCTAssertFalse(app.buttons["confirmRecipients"].isEnabled)
        tap("unblock-Sam")
        await waitUntil(app.buttons["confirmRecipients"], NSPredicate(format: "isEnabled == true"))
        app.navigationBars["Add people"].buttons.firstMatch.tap()
        tap("closeMembers")
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "Pair draft")
        back()
        tap("direct-\(group.id)")
        tap("showMembers")
        tap("Leave group")
        tap("Leave")
        XCTAssertTrue(app.buttons["newMessage"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["direct-\(group.id)"].exists)
        try await waitForState(device) { $0.directs.map(\.id) == [pair.channelId] }
    }

    @MainActor
    func testLeaveOnAnotherDeviceClosesOpenGroup() async throws {
        let device = try await Peer.connect(identity: identity)
        let ids = try [device.userId(named: "Ava"), device.userId(named: "Ben")]
        let group = try await device.client.createGroup(userIds: ids, name: "Book club")
        try launchFresh()
        signIn(identity)
        tap("direct-\(group.id)")
        send("On page ten")
        XCTAssertTrue(message(containing: "On page ten").waitForExistence(timeout: 10))
        try await device.client.leaveGroup(channelId: group.id)
        XCTAssertTrue(app.buttons["newMessage"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["direct-\(group.id)"].exists)
        XCTAssertFalse(message(containing: "On page ten").exists)
    }

    @MainActor
    func testPagingOnlyReadsVisibleMessagesAndReconnectReloads() async throws {
        let device = try await Peer.connect(identity: identity).client
        // A separate poster keeps the fixture peer below the send rate limit.
        let poster = try await Peer.connect(identity: "p-\(identity)").client
        let first = try await poster.sendDirect(peerId: device.state().me.id, content: "First page")
        let id = first.channelId
        var last = first
        for n in 2...52 {
            last = try await poster.sendMessage(channelId: id, content: "Note number \(n)", files: [])
        }
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"))
        signIn(identity)
        tap("direct-\(id)")
        XCTAssertTrue(message(containing: "Note number 52").waitForExistence(timeout: 10))
        try await waitForState(device) { state in
            state.readStates.contains { $0.channelId == id && $0.lastReadMessageId == last.id }
        }
        let start = message(containing: "First page")
        // The eager stack exposes loaded rows to XCTest even off screen.
        for _ in 0..<15 {
            if start.exists && start.isHittable { break }
            app.scrollViews.firstMatch.swipeDown(velocity: .fast)
        }
        await waitUntil(start, NSPredicate(format: "isHittable == true"), timeout: 5)
        XCTAssertTrue(app.buttons["jumpToLatest"].waitForExistence(timeout: 5))
        let hidden = try await poster.sendMessage(channelId: id, content: "Below the fold", files: [])
        XCTAssertTrue(message(containing: "Below the fold").waitForExistence(timeout: 10))
        XCTAssertFalse(message(containing: "Below the fold").isHittable)
        back()
        let row = app.buttons["direct-\(id)"]
        await waitUntil(row, NSPredicate(format: "label CONTAINS '1 unread'"))
        _ = try await device.markDirectRead(channelId: id, messageId: hidden.id)
        await waitUntil(row, NSPredicate(format: "NOT (label CONTAINS 'unread')"))
        row.tap()
        XCTAssertTrue(message(containing: "Below the fold").waitForExistence(timeout: 10))

        let down = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR")).appendingPathComponent(
            "proxy-down")
        try Data().write(to: down)
        addTeardownBlock { try? FileManager.default.removeItem(at: down) }
        XCTAssertTrue(app.descendants(matching: .any)["chatReconnecting"].waitForExistence(timeout: 10))
        try await poster.deleteMessage(messageId: hidden.id)
        _ = try await poster.sendMessage(channelId: id, content: "While offline", files: [])
        try FileManager.default.removeItem(at: down)
        XCTAssertTrue(message(containing: "While offline").waitForExistence(timeout: 30))
        XCTAssertFalse(message(containing: "Below the fold").exists)
    }
}
