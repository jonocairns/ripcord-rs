import XCTest

/// Exercise the generated Swift bindings against the same server as the app.
final class DirectBridgeTests: XCTestCase {
    @MainActor
    func testPairAndGroupKeepSeparateHistory() async throws {
        let identity = "bridge-\(UUID().uuidString.prefix(8).lowercased())"
        let peer = try await Peer.connect(identity: identity)
        let sam = try await Peer.connect().client
        defer {
            peer.client.close()
            sam.close()
        }
        let me = peer.client.state().me.id
        let other = sam.state().me.id
        XCTAssertTrue(peer.client.state().supportsDirects)
        XCTAssertTrue(peer.client.canSendDirect(peerId: other))
        let first = try await peer.client.sendDirect(peerId: other, content: "Private")
        XCTAssertLessThan(first.channelId, 0)
        let seen = try await sam.markDirectRead(channelId: first.channelId, messageId: first.id)
        XCTAssertEqual(seen.lastReadMessageId, first.id)
        _ = try await sam.sendMessage(channelId: first.channelId, content: "Reply", files: [])
        let group = try await peer.client.createGroup(
            userIds: [other, peer.userId(named: "Ava")], name: nil)
        XCTAssertNotEqual(group.id, first.channelId)
        XCTAssertEqual(group.kind, .groupDirect)
        XCTAssertTrue(group.memberIds.contains(me))
        let page = try await sam.listMessages(channelId: group.id, before: nil, limit: nil)
        XCTAssertTrue(page.messages.isEmpty)
        let renamed = try await sam.renameGroup(channelId: group.id, name: "Trio")
        XCTAssertEqual(renamed.name, "Trio")
        try await sam.leaveGroup(channelId: group.id)
        do {
            _ = try await sam.listMessages(channelId: group.id, before: nil, limit: nil)
            XCTFail("Sam still has access after leaving")
        } catch RipcordError.Api(.forbidden, _, _, _) {}
        let history = try await sam.listMessages(channelId: first.channelId, before: nil, limit: nil)
        XCTAssertEqual(history.messages.map(\.content), ["Reply", "Private"])
    }
}
