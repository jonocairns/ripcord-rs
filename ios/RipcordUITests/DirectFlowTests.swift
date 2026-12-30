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
    func testSwipeBackRestoresDetailsOrInboxForUnsentConversation() throws {
        let cancellation = "nz.ripcord.Ripcord.popCancelled.\(UUID().uuidString)"
        try launchFresh(environment: ["RIPCORD_TEST_POP_CANCELLED": cancellation])
        signIn(identity)
        tap("tabMessages")
        tap("newMessage")
        let search = app.textFields["memberSearch"]
        search.tap()
        search.typeText("Sam")
        tap("recipient-Sam")
        tap("confirmRecipients")
        let title = app.buttons["chatTitle"]
        XCTAssertTrue(title.wait(for: \.isHittable, toEqual: true, timeout: 10))
        XCTAssertTrue(title.label.contains("Sam"))

        // Pause before lifting so distance, not a flick, decides the native pop.
        let edge = app.coordinate(withNormalizedOffset: CGVector(dx: 0.005, dy: 0.4))
        let cancelled = XCTDarwinNotificationExpectation(notificationName: cancellation)
        edge.press(forDuration: 0.1, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.25, dy: 0.4)),
                   withVelocity: .slow, thenHoldForDuration: 0.4)
        // A missed drag leaves the title tappable too. Require UIKit's cancellation first.
        if #available(iOS 26, *) { wait(for: [cancelled], timeout: 5) }
        title.tap()
        XCTAssertTrue(app.navigationBars["Conversation details"].waitForExistence(timeout: 5))
        tap("closeMembers")

        edge.press(forDuration: 0.1, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.4)),
                   withVelocity: .slow, thenHoldForDuration: 0.4)
        XCTAssertTrue(app.buttons["newMessage"].wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(app.buttons["tabMessages"].isSelected)
        XCTAssertFalse(title.exists)
    }

    @MainActor
    func testFirstSendFromMemberKeepsRefusedDraftUntilDeliberateSend() async throws {
        let otherDevice = try await Peer.connect(identity: identity).client
        let me = otherDevice.state().me.id
        let sam = try await Peer.connect().client
        try launchFresh()
        signInToMessages()
        XCTAssertTrue(app.staticTexts["No conversations yet. Choose New message to start one."].exists)
        capture("direct-empty")
        tap("tabChannels")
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
        composer.tap()
        tap("dismissKeyboard")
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
        send("Thanks, Sam")
        XCTAssertTrue(message(containing: "Thanks, Sam").waitForExistence(timeout: 10))
        tap("dismissKeyboard")
        capture("direct-chat")
    }

    @MainActor
    func testEitherParticipantCanRetractTheirOwnBlockedReaction() async throws {
        let device = try await Peer.connect(identity: identity).client
        let sam = try await Peer.connect().client
        defer {
            device.close()
            sam.close()
        }
        let me = device.state().me.id
        let post = try await sam.sendDirect(peerId: me, content: "Meet at ten?")
        _ = try await sam.toggleReaction(messageId: post.id, emoji: "👍")
        try launchFresh()
        signInToMessages()
        tap("direct-\(post.channelId)")
        let chip = app.buttons["reaction-👍"]
        tap("reaction-👍")
        await waitUntil(chip, NSPredicate(format: "label == '👍, 2'"))
        try await device.setDirectBlock(userId: sam.state().me.id, blocked: true)
        XCTAssertTrue(app.buttons["unblock-Sam"].waitForExistence(timeout: 10))
        XCTAssertTrue(chip.isSelected && chip.isEnabled)
        capture("ios-blocked-shared")
        chip.tap()
        await waitUntil(chip, NSPredicate(format: "label == '👍, 1'"))
        XCTAssertFalse(chip.isSelected)
        XCTAssertFalse(chip.isEnabled)
        capture("ios-blocked-retracted")
        tap("unblock-Sam")
        await waitUntil(chip, NSPredicate(format: "isEnabled == true"))
        chip.tap()
        await waitUntil(chip, NSPredicate(format: "label == '👍, 2'"))
        capture("ios-unblocked")

        // An incoming block is private. Withdrawal still works, but tapping
        // again must not add the reaction back or explain the refusal.
        try await sam.setDirectBlock(userId: me, blocked: true)
        chip.tap()
        await waitUntil(chip, NSPredicate(format: "label == '👍, 1'"))
        chip.tap()
        XCTAssertTrue(app.alerts.staticTexts["This conversation is unavailable."].waitForExistence(timeout: 5))
        tap("OK")
        let after = try await sam.removeReaction(messageId: post.id, emoji: "👍")
        XCTAssertTrue(after.reactions.isEmpty)
        XCTAssertTrue(chip.waitForNonExistence(timeout: 10))
        try await sam.setDirectBlock(userId: me, blocked: false)
    }

    @MainActor
    func testCancellingFailedEditRestoresDraftWithoutRetry() async throws {
        let device = try await Peer.connect(identity: identity).client
        let peer = try await Peer.connect(identity: "x-\(identity)").client
        defer {
            device.close()
            peer.close()
        }
        let original = try await device.sendDirect(peerId: peer.state().me.id, content: "Original")
        try launchFresh()
        signInToMessages()
        tap("direct-\(original.channelId)")
        let row = message(containing: "Original")
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText("Unsent draft")
        tap("dismissKeyboard")
        row.press(forDuration: 1)
        tap("Edit")
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        app.typeText(" revised")

        // The other device deletes the target before this edit reaches the server.
        try await device.deleteMessage(messageId: original.id)
        tap("sendMessage")
        XCTAssertTrue(app.alerts.staticTexts["Message not found"].waitForExistence(timeout: 5))
        tap("OK")
        XCTAssertEqual(composer.value as? String, "Original revised")
        XCTAssertEqual(app.buttons["sendMessage"].label, "Retry")
        tap("cancelEdit")
        XCTAssertEqual(composer.value as? String, "Unsent draft")
        XCTAssertEqual(app.buttons["sendMessage"].label, "Send message")
        let history = try await peer.listMessages(channelId: original.channelId, before: nil, limit: nil)
        XCTAssertTrue(history.messages.isEmpty)
    }

    @MainActor
    func testCompactInboxKeepsOldUnreadAndSixRecentConversations() async throws {
        let device = try await Peer.connect(identity: identity)
        // Split 100 messages across two posters to stay below the per-user rate limit.
        let first = try await Peer.connect(identity: "x-\(identity)").client
        let second = try await Peer.connect(identity: "y-\(identity)").client
        defer {
            first.close()
            second.close()
            device.client.close()
        }
        let posters = [first, second]
        let old = try await device.client.createGroup(
            userIds: posters.map { $0.state().me.id }, name: "Weekend photos")
        for n in 0..<100 {
            _ = try await posters[n % 2].sendMessage(channelId: old.id, content: "Private note \(n)", files: [])
        }
        let names = [
            "Book club", "Coffee run", "Road trip", "Gig tickets", "Flat dinner", "Camping",
            "Friday planning and arrangements for the end of year picnic",
        ]
        let ids = try [device.userId(named: "Ava"), device.userId(named: "Ben")]
        var recent: [DirectSummary] = []
        for name in names {
            recent.append(try await device.client.createGroup(userIds: ids, name: name))
        }
        let latest = try await first.sendDirect(peerId: device.client.state().me.id, content: "Private reply")
        try launchFresh()
        signInToMessages()
        let pair = app.buttons["direct-\(latest.channelId)"]
        XCTAssertTrue(pair.label.contains("1 unread"))
        XCTAssertFalse(pair.label.contains("Private reply"))
        let unread = app.buttons["direct-\(old.id)"]
        XCTAssertTrue(unread.label.contains("100 unread"))
        XCTAssertFalse(unread.label.contains("Private note"))
        let hidden = app.buttons["direct-\(recent[0].id)"]
        XCTAssertFalse(hidden.exists)
        for group in recent.dropFirst() {
            XCTAssertTrue(app.buttons["direct-\(group.id)"].label.contains("Last activity"))
        }
        XCTAssertEqual(app.buttons["showAllDirects"].label, "Show all (9)")
        let inbox = app.buttons["tabMessages"]
        XCTAssertTrue(inbox.isSelected)
        XCTAssertEqual(inbox.value as? String, "101 unread")
        tap("tabChannels")
        XCTAssertFalse(unread.exists)
        openChannel("General Text")
        XCTAssertFalse(inbox.exists)
        tap("unreadDirects")
        // Check before tapping: XCTest can otherwise scroll a hidden row into view.
        XCTAssertTrue(unread.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(inbox.isSelected)
        let inboxY = pair.frame.minY
        tap("direct-\(recent[6].id)")
        XCTAssertTrue(app.buttons["chatTitle"].waitForExistence(timeout: 5))
        back()
        XCTAssertEqual(pair.frame.minY, inboxY, accuracy: 1)
        capture("direct-compact")
        tap("showAllDirects")
        XCTAssertTrue(hidden.exists)
        XCTAssertEqual(app.buttons["showAllDirects"].label, "Show less")
        // The new accessibility label arrives before the old one fades out.
        try await Task.sleep(for: .milliseconds(500))
        capture("direct-all")
        tap("showAllDirects")
        XCTAssertFalse(hidden.exists)
        tap("direct-\(recent[6].id)")
        XCTAssertTrue(app.descendants(matching: .any)["chatStart"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["chatTitle"].label.contains(names[6]))
        XCTAssertTrue(app.buttons["unreadDirects"].exists)
        capture("direct-long-name")
        tap("chatTitle")
        XCTAssertTrue(app.navigationBars["Conversation details"].waitForExistence(timeout: 5))
        capture("direct-long-details")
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
    func testIncomingFirstMessageKeepsUnsentDraft() async throws {
        let device = try await Peer.connect(identity: identity).client
        let sam = try await Peer.connect().client
        defer {
            device.close()
            sam.close()
        }
        try launchFresh()
        signInToMessages()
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
    func testPickerSearchRemovalAndOptionalDuplicateName() async throws {
        let device = try await Peer.connect(identity: identity)
        let longName = "Alexandria Montgomery"
        let ids = try [device.userId(named: "Ava"), device.userId(named: "Ben")]
        _ = try await device.client.createGroup(userIds: ids, name: "Planning")
        try launchFresh()
        signInToMessages()
        tap("newMessage")
        let confirm = app.buttons["confirmRecipients"]
        XCTAssertTrue(confirm.waitForExistence(timeout: 10))
        XCTAssertFalse(confirm.isEnabled)
        XCTAssertFalse(app.buttons["Block"].exists)
        capture("picker")
        tap("recipient-Ava")
        XCTAssertEqual(confirm.label, "Message")
        XCTAssertTrue(app.buttons["recipient-Ava"].isSelected)
        capture("picker-selected")
        let search = app.textFields["memberSearch"]
        search.tap()
        search.typeText("mont")
        XCTAssertFalse(app.buttons["recipient-Ava"].exists)
        XCTAssertTrue(app.buttons["remove-Ava"].exists)
        capture("picker-search")
        tap("recipient-\(longName)")
        XCTAssertEqual(confirm.label, "Start new group")
        XCTAssertFalse(app.staticTexts["duplicateGroupHint"].exists)
        capture("picker-long-name")
        tap("remove-\(longName)")
        XCTAssertEqual(confirm.label, "Message")
        tap("recipient-Ben")
        XCTAssertTrue(app.staticTexts["duplicateGroupHint"].exists)
        capture("picker-duplicate")
        tap("confirmRecipients")
        try await waitForState(device.client) { $0.directs.count == 2 }
        XCTAssertTrue(device.client.state().directs.contains { $0.name == nil && $0.kind == .groupDirect })
    }

    @MainActor
    func testPickerCountsLockedParticipantsTowardsLimit() async throws {
        let device = try await Peer.connect(identity: identity)
        var ids = try ["Sam", "Cleo", "Olive", "Tone"].map { try device.userId(named: $0) }
        for n in 1...4 {
            let peer = try await Peer.connect(identity: "\(identity)-\(n)")
            ids.append(peer.client.state().me.id)
            peer.client.close()
        }
        let group = try await device.client.createGroup(userIds: ids, name: "Team")
        try launchFresh()
        signInToMessages()
        tap("direct-\(group.id)")
        tap("chatTitle")
        tap("startNewGroup")
        let search = app.textFields["memberSearch"]
        search.tap()
        search.typeText("Ava")
        tap("recipient-Ava")
        XCTAssertTrue(app.buttons["confirmRecipients"].isEnabled)
        search.tap()
        search.typeText("Ben")
        XCTAssertFalse(app.buttons["recipient-Ben"].isEnabled)
        tap("remove-Ava")
        XCTAssertTrue(app.buttons["recipient-Ben"].isEnabled)
        XCTAssertFalse(app.buttons["confirmRecipients"].isEnabled)
    }

    @MainActor
    func testOwnerCanManageBlockedMemberAndMessageFromSheet() throws {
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
        tap("member-Alexandria Montgomery")
        XCTAssertTrue(app.buttons["sheetMessage"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.buttons["sheetMessage"].label, "Message Alexandria Montgomery")
        capture("member-actions")
        tap("sheetMessage")
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["chatTitle"].label.contains("Alexandria Montgomery"))
        tap("chatTitle")
        tap("member-Alexandria Montgomery")
        XCTAssertTrue(app.buttons["accountAccess"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["sheetMessage"].exists)
    }

    @MainActor
    func testServerBlockingWithoutConversationsOrSendPermission() async throws {
        try launchFresh()
        try signIn(fixture("RIPCORD_VISITOR_IDENTITY"), password: fixture("RIPCORD_VISITOR_PASSWORD"))
        tap("tabMessages")
        let conversations = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'direct-'"))
        XCTAssertFalse(conversations.firstMatch.exists)
        XCTAssertFalse(app.buttons["newMessage"].isEnabled)
        XCTAssertTrue(app.staticTexts["No conversations yet."].exists)
        capture("direct-empty-read-only")
        tap("tabChannels")
        tap("serverMenu")
        capture("server-menu")
        tap("serverMembers")
        let search = app.textFields["memberSearch"]
        XCTAssertTrue(search.waitForExistence(timeout: 10))
        capture("server-members")
        search.tap()
        search.typeText("sam\n")
        XCTAssertTrue(app.buttons["member-Sam"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["messageMember-Sam"].exists)
        XCTAssertFalse(app.buttons["block-Sam"].exists)
        tap("member-Sam")
        XCTAssertTrue(app.buttons["block-Sam"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["accountAccess"].exists)
        XCTAssertFalse(app.buttons["sheetMessage"].exists)
        capture("member-read-only")
        tap("block-Sam")
        XCTAssertTrue(app.alerts["Block Sam?"].waitForExistence(timeout: 5))
        capture("block-confirmation")
        tap("Cancel")
        tap("block-Sam")
        tap("Block member")
        XCTAssertTrue(app.buttons["member-Sam"].wait(for: \.label, toEqual: "Sam, Blocked", timeout: 10))
        tap("closeMembers")
        tap("serverMenu")
        tap("Blocked members")
        XCTAssertTrue(app.buttons["member-Sam"].waitForExistence(timeout: 10))
        capture("blocked-members")
        tap("member-Sam")
        tap("unblock-Sam")
        XCTAssertTrue(app.staticTexts["No blocked members"].waitForExistence(timeout: 10))
        capture("blocked-empty")
        tap("closeMembers")

        let host = try await Peer.connect(identity: identity)
        let visitor = try host.userId(named: "Alexandria Montgomery")
        let note = try await host.client.sendDirect(peerId: visitor, content: "Welcome!")
        tap("tabMessages")
        tap("direct-\(note.channelId)")
        XCTAssertTrue(message(containing: "Welcome!").waitForExistence(timeout: 10))
        XCTAssertFalse(composer.exists)
        XCTAssertTrue(app.staticTexts["readOnly"].label.contains("permission"))
        capture("direct-no-permission")
        tap("chatTitle")
        XCTAssertTrue(app.buttons["startNewGroup"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["startNewGroup"].isEnabled)
    }

    @MainActor
    func testStartNewGroupRenameBlockAndLeave() async throws {
        let device = try await Peer.connect(identity: identity).client
        let sam = try await Peer.connect().client
        defer { sam.close() }
        let pair = try await sam.sendDirect(peerId: device.state().me.id, content: "Pair history")
        try launchFresh()
        signInToMessages()
        tap("direct-\(pair.channelId)")
        XCTAssertTrue(message(containing: "Pair history").waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText("Pair draft")
        XCTAssertTrue(app.buttons["chatTitle"].label.contains("Conversation details"))
        tap("chatTitle")
        XCTAssertTrue(app.navigationBars["Conversation details"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.descendants(matching: .any)["member-Ava"].exists)
        capture("direct-pair-details")
        tap("startNewGroup")
        let explanation = app.staticTexts["This starts a separate group. Previous messages stay here."]
        XCTAssertTrue(explanation.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["recipient-Sam"].exists)
        XCTAssertFalse(app.buttons["confirmRecipients"].isEnabled)
        capture("picker-locked")
        tap("recipient-Ava")
        let search = app.textFields["memberSearch"]
        search.tap()
        search.typeText("Ben")
        XCTAssertTrue(app.buttons["recipient-Ben"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.descendants(matching: .any)["included-Sam"].isHittable)
        XCTAssertTrue(app.buttons["remove-Ava"].exists)
        XCTAssertFalse(app.buttons["remove-Sam"].exists)
        capture("direct-group-picker")
        tap("confirmRecipients")
        try await waitForState(device) { $0.directs.contains { $0.kind == .groupDirect } }
        let group = try XCTUnwrap(device.state().directs.first { $0.kind == .groupDirect })
        let title = app.descendants(matching: .any)["chatTitle"]
        await waitUntil(title, NSPredicate(format: "label CONTAINS '3 members'"))
        await waitUntil(app.descendants(matching: .any)["chatStart"], NSPredicate(format: "label CONTAINS 'starts fresh'"))
        XCTAssertFalse(message(containing: "Pair history").exists)
        XCTAssertNotEqual(composer.value as? String, "Pair draft")
        XCTAssertFalse(app.buttons["attachPhoto"].exists)
        capture("direct-fresh-group")
        tap("chatTitle")
        XCTAssertTrue(app.buttons["Rename group"].waitForExistence(timeout: 5))
        capture("direct-group-details")
        tap("Rename group")
        app.alerts.textFields.firstMatch.tap()
        app.alerts.textFields.firstMatch.typeText("Friday plans")
        tap("Save")
        tap("member-Sam")
        XCTAssertTrue(app.buttons["sheetMessage"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["accountAccess"].exists)
        tap("block-Sam")
        tap("Block member")
        XCTAssertTrue(app.buttons["member-Sam"].wait(for: \.label, toEqual: "Sam, Blocked", timeout: 10))
        tap("closeMembers")
        await waitUntil(title, NSPredicate(format: "label CONTAINS 'Friday plans'"))
        send("An existing group still works")
        XCTAssertTrue(message(containing: "still works").waitForExistence(timeout: 10))
        tap("dismissKeyboard")
        capture("direct-group")
        back()
        tap("direct-\(pair.channelId)")
        let lock = app.staticTexts["readOnly"]
        await waitUntil(lock, NSPredicate(format: "label CONTAINS 'You blocked Sam.'"))
        XCTAssertFalse(composer.exists)
        capture("direct-blocked")
        tap("unblock-Sam")
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "Pair draft")
        try await device.setDirectBlock(userId: sam.state().me.id, blocked: true)
        XCTAssertTrue(lock.waitForExistence(timeout: 10))
        tap("chatTitle")
        tap("startNewGroup")
        tap("recipient-Ava")
        XCTAssertFalse(app.buttons["confirmRecipients"].isEnabled)
        capture("picker-blocked")
        // The underlying conversation also has an inline Unblock button.
        app.collectionViews.buttons["unblock-Sam"].tap()
        await waitUntil(app.buttons["confirmRecipients"], NSPredicate(format: "isEnabled == true"))
        app.navigationBars["Start new group"].buttons.firstMatch.tap()
        tap("closeMembers")
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "Pair draft")
        back()
        tap("direct-\(group.id)")
        tap("chatTitle")
        tap("Leave group")
        tap("Leave")
        XCTAssertTrue(app.buttons["newMessage"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["direct-\(group.id)"].exists)
        try await waitForState(device) { $0.directs.map(\.id) == [pair.channelId] }
    }

    @MainActor
    func testLastGroupMemberKeepsHistoryWithoutComposer() async throws {
        let device = try await Peer.connect(identity: identity).client
        let first = try await Peer.connect(identity: "x-\(identity)").client
        let second = try await Peer.connect(identity: "y-\(identity)").client
        defer {
            device.close()
            first.close()
            second.close()
        }
        let group = try await device.createGroup(userIds: [first.state().me.id, second.state().me.id], name: nil)
        _ = try await first.sendMessage(channelId: group.id, content: "See you next time", files: [])
        try await first.leaveGroup(channelId: group.id)
        try launchFresh()
        signInToMessages()
        tap("direct-\(group.id)")
        XCTAssertTrue(message(containing: "See you next time").waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["chatTitle"].label.contains("2 members"))
        XCTAssertTrue(composer.exists)
        try await second.leaveGroup(channelId: group.id)
        let lock = app.staticTexts["readOnly"]
        await waitUntil(lock, NSPredicate(format: "label CONTAINS 'Everyone else has left this group.'"))
        XCTAssertFalse(composer.exists)
        XCTAssertTrue(message(containing: "See you next time").exists)
        XCTAssertTrue(app.buttons["chatTitle"].label.contains("Only you, 1 member,"))
        capture("direct-sole-member")
        back()
        let label = app.buttons["direct-\(group.id)"].label
        XCTAssertTrue(label.contains("Only you"))
        XCTAssertTrue(label.contains("1 member"))
        XCTAssertFalse(label.contains("1 members"))
    }

    @MainActor
    func testLeaveOnAnotherDeviceClosesOpenGroup() async throws {
        let device = try await Peer.connect(identity: identity)
        let ids = try [device.userId(named: "Ava"), device.userId(named: "Ben")]
        let group = try await device.client.createGroup(userIds: ids, name: "Book club")
        try launchFresh()
        signInToMessages()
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
