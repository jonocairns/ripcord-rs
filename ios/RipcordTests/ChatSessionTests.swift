import XCTest

@testable import Ripcord

/// Use real membership and message events without launching a UI for each permutation.
@MainActor
final class ChatSessionTests: XCTestCase {
    private func signedIn(_ identity: String? = nil) async throws -> (SessionModel, Client) {
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        session.serverURL = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_SERVER_URL"])
        session.identity = identity ?? "ios-chat-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn(mode: identity == nil ? .register : .signIn)
        addTeardownBlock { @MainActor in await session.signOut() }
        return (session, try XCTUnwrap(session.client, session.errorMessage ?? "Sign-in failed"))
    }

    private func waitFor(_ condition: () -> Bool, file: StaticString = #filePath, line: UInt = #line) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition(), .now < deadline { try await Task.sleep(for: .milliseconds(50)) }
        XCTAssertTrue(condition(), file: file, line: line)
    }

    func testChannelHistoryLoadsAllThreePagesInOrder() async throws {
        let (session, _) = try await signedIn()
        let id = try XCTUnwrap(session.state?.channels.first { $0.name == "history" }?.id)
        let chat = try XCTUnwrap(session.openChat(.channel(id)))
        await chat.reload()
        XCTAssertTrue(chat.list.hasOlder)
        await chat.loadOlder()
        XCTAssertTrue(chat.list.hasOlder)
        await chat.loadOlder()
        XCTAssertFalse(chat.list.hasOlder)
        XCTAssertEqual(chat.list.messages.map(\.content), (1...120).map { "History message \($0)" })
    }

    func testBlocksAllowReactionWithdrawalWithoutDisclosingWhoBlocked() async throws {
        let (_, peer) = try await signedIn()
        let (session, client) = try await signedIn()
        let me = client.state().me.id
        let other = peer.state().me.id
        let post = try await peer.sendDirect(peerId: me, content: "Meet at ten?")
        try await waitFor { session.state?.directs.first?.id == post.channelId }
        let chat = try XCTUnwrap(session.openChat(.peer(other)))
        await chat.reload()

        _ = try await peer.toggleReaction(messageId: post.id, emoji: "👍")
        await chat.changeReaction(post.id, emoji: "👍")
        try await waitFor { chat.list.messages.first?.reactions.count == 2 }
        try await client.setDirectBlock(userId: other, blocked: true)
        try await waitFor { !session.can(.reactToMessages, in: post.channelId) }
        XCTAssertTrue(client.canRetractPairReaction(channelId: post.channelId))
        await chat.changeReaction(post.id, emoji: "👍", removeOnly: true)
        XCTAssertEqual(chat.list.messages.first?.reactions.map(\.userId), [other])

        // A block in the other direction must never be disclosed to this account.
        try await client.setDirectBlock(userId: other, blocked: false)
        try await waitFor { session.can(.reactToMessages, in: post.channelId) }
        await chat.changeReaction(post.id, emoji: "👍")
        try await waitFor { chat.list.messages.first?.reactions.count == 2 }
        try await peer.setDirectBlock(userId: me, blocked: true)
        await chat.changeReaction(post.id, emoji: "👍", removeOnly: true)
        XCTAssertNil(chat.draft.errorMessage)
        await chat.changeReaction(post.id, emoji: "👍")
        XCTAssertEqual(chat.draft.errorMessage, "This conversation is unavailable.")
        let history = try await peer.listMessages(channelId: post.channelId, before: nil, limit: nil)
        XCTAssertEqual(history.messages.first?.reactions.map(\.userId), [other])
    }

    func testMemberCanReadButNotWriteAnnouncements() async throws {
        let (session, client) = try await signedIn()
        let channels = client.state().channels
        let announcements = try XCTUnwrap(channels.first { $0.name == "announcements" })
        XCTAssertFalse(session.can(.sendMessages, in: announcements.id))
        XCTAssertFalse(channels.contains { $0.name == "moderators" })
        let id = try XCTUnwrap(channels.first { $0.name == "General Text" }?.id)
        XCTAssertTrue(session.can(.sendMessages, in: id))
        let chat = try XCTUnwrap(session.openChat(.channel(announcements.id)))
        await chat.reload()
        XCTAssertTrue(chat.list.messages.contains { $0.content.contains("Announcements land here") })
    }

    func testCancellingFailedEditRestoresDraftWithoutRetry() async throws {
        let (_, peer) = try await signedIn()
        let (session, client) = try await signedIn()
        let (_, device) = try await signedIn(client.state().me.identity)
        let id = peer.state().me.id
        let original = try await device.sendDirect(peerId: id, content: "Original")
        try await waitFor { session.state?.directs.first?.id == original.channelId }
        let chat = try XCTUnwrap(session.openChat(.peer(id)))
        await chat.reload()
        chat.draft.input = "Unsent draft"
        chat.draft.editing = try XCTUnwrap(chat.list.messages.first)
        chat.draft.input += " revised"
        try await device.deleteMessage(messageId: original.id)
        try await waitFor { chat.list.messages.isEmpty }
        _ = await chat.submit()
        XCTAssertEqual(chat.draft.errorMessage, "Message not found")
        XCTAssertEqual(chat.draft.input, "Original revised")
        XCTAssertTrue(chat.draft.showRetry)
        chat.draft.editing = nil
        XCTAssertEqual(chat.draft.input, "Unsent draft")
        XCTAssertFalse(chat.draft.showRetry)
        let history = try await peer.listMessages(channelId: original.channelId, before: nil, limit: nil)
        XCTAssertTrue(history.messages.isEmpty)
    }

    func testGroupKeepsItsOwnHistoryThroughBlocksAndDepartures() async throws {
        let (_, first) = try await signedIn()
        let (_, second) = try await signedIn()
        let (session, client) = try await signedIn()
        let ids = [first.state().me.id, second.state().me.id]
        let named = try await client.createGroup(userIds: ids, name: "Planning")
        let group = try await client.createGroup(userIds: ids, name: nil)
        XCTAssertNotEqual(named.id, group.id)
        XCTAssertNil(group.name)
        _ = try await first.sendMessage(channelId: group.id, content: "See you next time", files: [])
        try await first.leaveGroup(channelId: group.id)
        let destination = ChatDestination.group(group.id)
        try await waitFor { session.state?.directs.first { $0.id == group.id }?.memberIds.count == 2 }
        let chat = try XCTUnwrap(session.openChat(destination))
        await chat.reload()
        XCTAssertEqual(chat.list.messages.map(\.content), ["See you next time"])
        try await client.setDirectBlock(userId: ids[1], blocked: true)
        try await waitFor { !client.canSendDirect(peerId: ids[1]) }
        XCTAssertTrue(session.can(.sendMessages, in: group.id))
        chat.draft.input = "An existing group still works"
        let sent = await chat.submit()
        XCTAssertTrue(sent)
        let history = try await second.listMessages(channelId: group.id, before: nil, limit: nil)
        XCTAssertEqual(history.messages.map(\.content), ["An existing group still works", "See you next time"])
        try await second.leaveGroup(channelId: group.id)
        try await waitFor { session.state?.directs.first { $0.id == group.id }?.memberIds.count == 1 }
        XCTAssertFalse(session.can(.sendMessages, in: group.id))
        let state = try XCTUnwrap(session.state)
        let room = try XCTUnwrap(destination.room(in: state, directory: session.directory))
        XCTAssertEqual(room.name, "Only you")
        XCTAssertEqual(room.topic, "1 member")
        XCTAssertEqual(destination.sendRestriction(in: state, directory: session.directory).reason,
                       "Everyone else has left this group.")
        await chat.reload()
        XCTAssertEqual(chat.list.messages.map(\.content), ["See you next time", "An existing group still works"])
    }
}
