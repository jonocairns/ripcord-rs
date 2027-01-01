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
        XCTAssertTrue(app.buttons["tabMessages"].waitForExistence(timeout: 10))
    }

    @MainActor
    private func signInToMessages() {
        signIn(identity, password: "\(identity)-password")
        tap("tabMessages")
    }

    @MainActor
    private func waitForState(
        _ client: Client,
        failure: () -> String = { "The second client did not receive the expected state change" },
        _ matches: (ClientState) -> Bool
    ) async throws {
        for _ in 0..<100 {
            if matches(client.state()) { return }
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTFail(failure())
    }

    @MainActor
    private func waitForRead(through messageId: Int64, in channelId: Int64, on device: Client) async throws {
        try await waitForState(device, failure: {
            let read = device.state().readStates.first { $0.channelId == channelId }
            let row = self.app.descendants(matching: .any)["message-\(messageId)"]
            return "Expected read through \(messageId), got \(String(describing: read?.lastReadMessageId)); "
                + "row \(row.frame), history \(self.app.scrollViews.firstMatch.frame)"
        }) { state in
            state.readStates.contains { $0.channelId == channelId && $0.lastReadMessageId == messageId }
        }
    }

    @MainActor
    func testSwipeBackRestoresDetailsOrInboxForUnsentConversation() async throws {
        let cancellation = "nz.ripcord.Ripcord.popCancelled.\(UUID().uuidString)"
        let device = try await Peer.connect(identity: identity)
        defer { device.client.close() }
        try launchFresh(environment: ["RIPCORD_TEST_POP_CANCELLED": cancellation])
        signInToMessages()
        tap("newMessage")
        tap("recipient-Ava")
        tap("confirmRecipients")
        let title = app.buttons["chatTitle"]
        XCTAssertTrue(title.wait(for: \.isHittable, toEqual: true, timeout: 10))
        XCTAssertTrue(title.label.contains("Ava"))

        // Pause before lifting so distance, not a flick, decides the native pop.
        let edge = app.coordinate(withNormalizedOffset: CGVector(dx: 0.005, dy: 0.4))
        let cancelled = XCTDarwinNotificationExpectation(notificationName: cancellation)
        edge.press(forDuration: 0.1, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.25, dy: 0.4)),
                   withVelocity: .slow, thenHoldForDuration: 0.4)
        // A missed drag leaves the title tappable too. Require UIKit's cancellation first.
        if #available(iOS 26, *) { await fulfillment(of: [cancelled], timeout: 5) }
        title.tap()
        XCTAssertTrue(app.navigationBars["Conversation details"].waitForExistence(timeout: 5))
        tap("closeMembers")

        edge.press(forDuration: 0.1, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.4)),
                   withVelocity: .slow, thenHoldForDuration: 0.4)
        XCTAssertTrue(app.buttons["newMessage"].wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(app.buttons["tabMessages"].isSelected)
        XCTAssertFalse(title.exists)
        XCTAssertTrue(device.client.state().directs.isEmpty)

        // Starting over must not send to the abandoned recipient.
        tap("newMessage")
        tap("recipient-Cleo")
        tap("recipient-Ben")
        tap("confirmRecipients")
        try await waitForState(device.client) { $0.directs.count == 1 }
        let group = try XCTUnwrap(device.client.state().directs.first)
        let members = try [device.client.state().me.id, device.userId(named: "Cleo"), device.userId(named: "Ben")]
        XCTAssertEqual(Set(group.memberIds), Set(members))
        tap("chatTitle")
        tap("Leave group")
        tap("Leave")
        XCTAssertTrue(app.buttons["newMessage"].waitForExistence(timeout: 10))
        try await waitForState(device.client) { $0.directs.isEmpty }
    }

    @MainActor
    func testFirstSendFromMemberKeepsRefusedDraftUntilDeliberateSend() async throws {
        let otherDevice = try await Peer.connect(identity: identity).client
        let me = otherDevice.state().me.id
        let sam = try await Peer.connect().client
        defer { otherDevice.close(); sam.close() }
        try launchFresh()
        signIn(identity, password: "\(identity)-password")
        openChannel("General Text")
        composer.tap()
        composer.typeText("For everyone")
        tap("showMembers")
        capture("members")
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
        XCTAssertTrue(app.buttons["tabMessages"].isSelected)
        tap("tabChannels")
        openChannel("General Text")
        XCTAssertEqual(composer.value as? String, "For everyone")
        back()

        // The recipient's block isn't disclosed to the picker. The failed
        // first send must leave neither a pair nor a lost draft.
        try await sam.setDirectBlock(userId: me, blocked: true)
        tap("tabMessages")
        tap("newMessage")
        tap("recipient-Sam")
        tap("confirmRecipients")
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "Just for you")
        tap("sendMessage")
        XCTAssertTrue(app.alerts.staticTexts["This conversation is unavailable."].waitForExistence(timeout: 5))
        capture("direct-unavailable")
        tap("OK")
        XCTAssertEqual(composer.value as? String, "Just for you")
        XCTAssertEqual(app.buttons["sendMessage"].label, "Send message")
        XCTAssertFalse(app.buttons["Retry"].exists)
        XCTAssertTrue(otherDevice.state().directs.isEmpty)
        try await sam.setDirectBlock(userId: me, blocked: false)
        tap("sendMessage")
        XCTAssertTrue(message(containing: "Just for you").waitForExistence(timeout: 10))
        try await waitForState(sam) { $0.directs.contains { $0.memberIds.contains(me) } }
        let pair = try XCTUnwrap(sam.state().directs.first { $0.memberIds.contains(me) })
        let history = try await sam.listMessages(channelId: pair.id, before: nil, limit: nil)
        XCTAssertEqual(history.messages.map(\.content), ["Just for you"])
        back()
        tap("tabChannels")
        let channel = "network-and-infrastructure"
        openChannel(channel)
        XCTAssertEqual(title.label, channel)
        XCTAssertFalse(app.buttons["unreadDirects"].exists)
        let reply = try await sam.sendMessage(channelId: pair.id, content: "Got it!", files: [])
        await waitUntil(app.buttons["unreadDirects"], NSPredicate(format: "label CONTAINS '1 unread'"))
        XCTAssertTrue(app.buttons["showMembers"].isHittable)
        XCTAssertTrue(app.buttons["unreadDirects"].isHittable)
        capture("direct-unread-in-channel")
        // All three actions should stay one tap away, without opening an overflow menu.
        composer.tap()
        XCTAssertTrue(app.buttons["dismissKeyboard"].wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(app.buttons["showMembers"].isHittable)
        XCTAssertTrue(app.buttons["unreadDirects"].isHittable)
        // A truncated title still needs a long-press target for the Large Content Viewer.
        XCTAssertTrue(title.isHittable)
        XCTAssertEqual(title.value as? String, "Home networking")
        tap("dismissKeyboard")
        tap("unreadDirects")
        let row = "direct-\(pair.id)"
        await waitUntil(app.buttons[row], NSPredicate(format: "label CONTAINS '1 unread'"))
        XCTAssertTrue(app.buttons[row].label.contains("Last activity"))
        XCTAssertFalse(app.buttons[row].label.contains("Got it!"))
        capture("direct-inbox")
        tap(row)
        XCTAssertTrue(message(containing: "Got it!").waitForExistence(timeout: 10))
        try await waitForRead(through: reply.id, in: pair.id, on: otherDevice)
        XCTAssertFalse(app.buttons["unreadDirects"].exists)
        capture("direct-chat")
    }

    @MainActor
    func testDuplicateNamesIdentifyTheRightBlockedPeer() async throws {
        // Private logins share the fallback display name.
        let device = try await Peer.connect(identity: identity).client
        let first = try await Peer.connect(identity: "x-\(identity)@example.org").client
        let second = try await Peer.connect(identity: "y-\(identity)@example.org").client
        defer {
            device.close()
            first.close()
            second.close()
        }
        let a = first.state().me.id
        let b = second.state().me.id
        let group = try await device.createGroup(userIds: [a, b], name: nil)
        let one = try await first.sendDirect(peerId: device.state().me.id, content: "First")
        let two = try await second.sendDirect(peerId: device.state().me.id, content: "Second")
        try await device.setDirectBlock(userId: a, blocked: true)
        try await device.setDirectBlock(userId: b, blocked: true)
        try launchFresh()
        signInToMessages()
        let groupRow = app.buttons["direct-\(group.id)"]
        for (id, pair) in [(a, one), (b, two)] {
            let name = "RipcordUser #\(id)"
            XCTAssertTrue(groupRow.label.contains(name))
            XCTAssertTrue(app.buttons["direct-\(pair.channelId)"].label.contains(name))
        }
        capture("direct-duplicates")
        tap("direct-\(two.channelId)")
        let unblock = app.buttons["unblock-RipcordUser #\(b)"]
        XCTAssertTrue(unblock.waitForExistence(timeout: 5))
        XCTAssertEqual(unblock.label, "Unblock RipcordUser #\(b)")
        XCTAssertTrue(app.buttons["chatTitle"].label.contains("RipcordUser #\(b)"))
        XCTAssertEqual(app.staticTexts["readOnly"].label, "You blocked RipcordUser #\(b).")
        capture("direct-duplicate-blocked")
        unblock.tap()
        try await waitForState(device) { $0.blockedUserIds == [a] }
        XCTAssertTrue(composer.waitForExistence(timeout: 5))
    }

    @MainActor
    func testBlockingStopsMessagesButKeepsOwnerAccessToAccountRecovery() throws {
        try launchFresh()
        try signIn(fixture("RIPCORD_OWNER_IDENTITY"), password: fixture("RIPCORD_OWNER_PASSWORD"))
        tap("showMembers")
        let row = app.buttons["member-Ava"]
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["member-Olive"].exists)
        XCTAssertFalse(app.buttons["messageMember-Olive"].exists)
        row.tap()
        tap("block-Ava")
        tap("Block member")
        XCTAssertTrue(row.wait(for: \.label, toEqual: "Ava, Blocked", timeout: 10))
        XCTAssertFalse(app.buttons["messageMember-Ava"].exists)
        capture("member-directory")
        row.tap()
        XCTAssertTrue(app.buttons["unblock-Ava"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["sheetMessage"].exists)
        XCTAssertEqual(app.buttons["accountAccess"].label, "Account access for Ava")
        capture("member-blocked-owner")
        tap("accountAccess")
        XCTAssertTrue(app.navigationBars["Account access"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Reset password"].isEnabled)
        app.navigationBars["Account access"].buttons.firstMatch.tap()
        tap("member-Ava")
        tap("unblock-Ava")
        XCTAssertTrue(app.buttons["messageMember-Ava"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testReadOnlyVisitorCanBlockTheSenderWithoutBeingAbleToReply() async throws {
        let sam = try await Peer.connect()
        defer { sam.client.close() }
        let visitor = try sam.userId(named: "Alexandria Montgomery")
        let note = try await sam.client.sendDirect(peerId: visitor, content: "Welcome!")
        try launchFresh()
        try signIn(fixture("RIPCORD_VISITOR_IDENTITY"), password: fixture("RIPCORD_VISITOR_PASSWORD"))
        tap("tabMessages")
        XCTAssertFalse(app.buttons["newMessage"].isEnabled)
        tap("direct-\(note.channelId)")
        XCTAssertTrue(message(containing: "Welcome!").waitForExistence(timeout: 10))
        XCTAssertFalse(composer.exists)
        let readOnly = app.staticTexts["readOnly"]
        XCTAssertTrue(readOnly.label.contains("permission"))
        tap("chatTitle")
        XCTAssertTrue(app.buttons["startNewGroup"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["startNewGroup"].isEnabled)
        tap("member-Sam")
        XCTAssertFalse(app.buttons["accountAccess"].exists)
        tap("block-Sam")
        tap("Block member")
        XCTAssertTrue(app.buttons["member-Sam"].wait(for: \.label, toEqual: "Sam, Blocked", timeout: 10))
        tap("closeMembers")
        do {
            _ = try await sam.client.sendDirect(peerId: visitor, content: "Blocked")
            XCTFail("The visitor's block did not stop the sender")
        } catch RipcordError.Api(.forbidden, _, _, _) {}
        tap("unblock-Sam")
        await waitUntil(readOnly, NSPredicate(format: "label CONTAINS 'permission'"))
        XCTAssertFalse(composer.exists)
    }

    @MainActor
    func testGroupStartsPrivateAndClosesWhenAnotherDeviceLeaves() async throws {
        let otherDevice = try await Peer.connect(identity: identity)
        let device = otherDevice.client
        let sam = try await Peer.connect().client
        defer { device.close(); sam.close() }
        let recipients = try [sam.state().me.id, otherDevice.userId(named: "Ava")]
        try launchFresh()
        signInToMessages()
        tap("newMessage")
        tap("recipient-Sam")
        tap("confirmRecipients")
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText("Pair draft")
        XCTAssertTrue(device.state().directs.isEmpty)
        // The open draft must become the incoming pair without navigating away.
        let pair = try await sam.sendDirect(peerId: device.state().me.id, content: "Pair history")
        XCTAssertTrue(message(containing: "Pair history").waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "Pair draft")
        tap("chatTitle")
        XCTAssertTrue(app.navigationBars["Conversation details"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.descendants(matching: .any)["member-Ava"].exists)
        capture("direct-pair-details")
        tap("startNewGroup")
        let explanation = app.staticTexts["This starts a separate group. Previous messages stay here."]
        XCTAssertTrue(explanation.waitForExistence(timeout: 5))
        tap("recipient-Ava")
        tap("confirmRecipients")
        try await waitForState(device) { $0.directs.count == 2 }
        let group = try XCTUnwrap(device.state().directs.first { $0.kind == .groupDirect })
        XCTAssertNil(group.name)
        XCTAssertEqual(Set(group.memberIds), Set(recipients + [device.state().me.id]))
        let title = app.descendants(matching: .any)["chatTitle"]
        await waitUntil(title, NSPredicate(format: "label CONTAINS '3 members'"))
        await waitUntil(app.descendants(matching: .any)["chatStart"], NSPredicate(format: "label CONTAINS 'starts fresh'"))
        XCTAssertFalse(message(containing: "Pair history").exists)
        XCTAssertNotEqual(composer.value as? String, "Pair draft")
        XCTAssertFalse(app.buttons["attachPhoto"].exists)
        capture("direct-fresh-group")
        let history = try await sam.listMessages(channelId: group.id, before: nil, limit: nil)
        XCTAssertTrue(history.messages.isEmpty)
        send("Group only")
        XCTAssertTrue(message(containing: "Group only").waitForExistence(timeout: 10))
        try await device.leaveGroup(channelId: group.id)
        XCTAssertTrue(app.buttons["newMessage"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["direct-\(group.id)"].exists)
        XCTAssertFalse(message(containing: "Group only").exists)
        tap("direct-\(pair.channelId)")
        XCTAssertTrue(message(containing: "Pair history").waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "Pair draft")
        XCTAssertFalse(message(containing: "Group only").exists)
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
        signInToMessages()
        tap("direct-\(id)")
        let latest = message(containing: "Note number 52")
        XCTAssertTrue(latest.waitForExistence(timeout: 10))
        try await waitForRead(through: last.id, in: id, on: device)
        XCTAssertTrue(latest.isHittable, "Latest row \(latest.frame), history \(app.scrollViews.firstMatch.frame)")
        let start = message(containing: "First page")
        // The eager stack exposes loaded rows to XCTest even off screen.
        for _ in 0..<15 {
            if start.exists && start.isHittable { break }
            app.scrollViews.firstMatch.swipeDown(velocity: .fast)
        }
        await waitUntil(start, NSPredicate(format: "isHittable == true"), timeout: 5)
        let jump = app.buttons["jumpToLatest"]
        XCTAssertTrue(jump.waitForExistence(timeout: 5))
        XCTAssertTrue(app.scrollViews.firstMatch.frame.contains(jump.frame), "Jump should float over history")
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

        // Even at the bottom, less than half of this message fits on screen.
        let tall = try await poster.sendMessage(
            channelId: id, content: String(repeating: "Another line\n", count: 160) + "Last line", files: [])
        let longRow = message(containing: "Last line")
        XCTAssertTrue(longRow.waitForExistence(timeout: 10))
        try await waitForRead(through: tall.id, in: id, on: device)
        let history = app.scrollViews.firstMatch.frame
        XCTAssertGreaterThan(longRow.frame.height, history.height * 2)
        XCTAssertTrue((history.minY...history.maxY).contains(longRow.frame.maxY))
    }
}
