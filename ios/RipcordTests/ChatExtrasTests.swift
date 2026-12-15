import XCTest

@testable import Ripcord

final class ChatExtrasTests: XCTestCase {
    private func reaction(_ userId: Int64, _ emoji: String) -> Reaction {
        Reaction(userId: userId, emoji: emoji, createdAt: 0)
    }

    func testReactionChipsGroupInFirstUseOrderAndMarkMine() {
        let reactions = [
            reaction(2, "👍"), reaction(3, "🎉"), reaction(9, "👍"), reaction(4, "<:party:3>"),
            reaction(3, "👍"),
        ]
        XCTAssertEqual(
            ReactionChip.chips(reactions, me: 9),
            [
                ReactionChip(emoji: "👍", count: 3, reacted: true),
                ReactionChip(emoji: "🎉", count: 1, reacted: false),
                ReactionChip(emoji: "<:party:3>", count: 1, reacted: false),
            ])
        // Signed out of the state, nothing is the user's.
        XCTAssertFalse(ReactionChip.chips(reactions, me: nil).contains(where: \.reacted))
    }

    func testCustomEmojiChipsReadTheirNameAndDeletedOnesStayText() {
        let custom = ReactionChip(emoji: "<:party_2:31>", count: 1, reacted: false)
        XCTAssertEqual(custom.custom?.name, "party_2")
        XCTAssertEqual(custom.custom?.id, 31)
        XCTAssertEqual(custom.text, ":party_2:")
        // The server sends `:name:` once the emoji is deleted.
        let deleted = ReactionChip(emoji: ":party:", count: 1, reacted: false)
        XCTAssertNil(deleted.custom)
        XCTAssertEqual(deleted.text, ":party:")
        XCTAssertNil(ReactionChip(emoji: "👍", count: 1, reacted: false).custom)
    }

    func testChipsOfDeletedCustomEmojiAreMarkedDeleted() {
        let party = Emoji(
            id: 3, name: "party",
            file: FileRef(
                id: 1, name: "p.png", originalName: "p.png", mimeType: "image/png", size: 1,
                accessToken: nil),
            userId: 1, createdAt: 0)
        let emojis: [Int64: Emoji] = [3: party]
        func chip(_ emoji: String) -> ReactionChip {
            ReactionChip(emoji: emoji, count: 1, reacted: false)
        }
        XCTAssertFalse(chip("<:party:3>").deleted(emojis: emojis))
        XCTAssertFalse(chip("👍").deleted(emojis: emojis))
        // As the server sends it once deleted, and a token not yet updated.
        XCTAssertTrue(chip(":party:").deleted(emojis: emojis))
        XCTAssertTrue(chip("<:gone:9>").deleted(emojis: emojis))
    }

    func testPendingPhotosExpireBeforeTheServerDeletesThem() {
        let uploaded = Date(timeIntervalSince1970: 1_000)
        let file = PendingFile(
            file: TempFile(id: "t", originalName: "photo.jpg", size: 1, md5: "", extension: ".jpg"),
            preview: nil, uploadedAt: uploaded)
        XCTAssertFalse(file.expired(now: uploaded.addingTimeInterval(269)))
        XCTAssertTrue(file.expired(now: uploaded.addingTimeInterval(270)))
        // The server's limit is 5 minutes.
        XCTAssertLessThan(PendingFile.lifetime, 300)
    }

    func testTypingShowsEachMemberForEightSecondsAfterTheirLatestSignal() {
        let names: [Int64: String] = [1: "Sam", 2: "Ava", 3: "Ben"]
        let start = Date(timeIntervalSince1970: 1_000)
        var typing = TypingIndicator()
        typing.signalled(1, at: start)
        typing.signalled(2, at: start.addingTimeInterval(5))
        XCTAssertEqual(
            typing.line(names: names, now: start.addingTimeInterval(7)), "Ava and Sam are typing…")
        // Sam's signal is exactly eight seconds old.
        XCTAssertEqual(
            typing.line(names: names, now: start.addingTimeInterval(8)), "Ava is typing…")

        // A new signal keeps Sam shown.
        typing.signalled(1, at: start.addingTimeInterval(9))
        typing.expire(now: start.addingTimeInterval(14))
        XCTAssertEqual(Set(typing.signals.keys), [1])
        XCTAssertEqual(
            typing.line(names: names, now: start.addingTimeInterval(14)), "Sam is typing…")
        XCTAssertNil(typing.line(names: names, now: start.addingTimeInterval(17)))
    }

    func testTypingEndsWithTheMessageAndLeavesOutUnknownMembers() {
        let names: [Int64: String] = [1: "Sam", 2: "Ava", 3: "Ben"]
        let now = Date(timeIntervalSince1970: 1_000)
        var typing = TypingIndicator()
        for id: Int64 in [1, 2, 3] { typing.signalled(id, at: now) }
        XCTAssertEqual(typing.line(names: names, now: now), "Several people are typing…")
        typing.stopped(3)
        typing.signalled(42, at: now)
        XCTAssertEqual(typing.line(names: names, now: now), "Ava and Sam are typing…")
    }

    private func member(_ id: Int64, _ name: String, _ status: PresenceStatus, banned: Bool = false)
        -> Member
    {
        Member(
            id: id, name: name, bio: nil, bannerColor: nil, roleIds: [], banned: banned,
            status: status, createdAt: 0, avatar: nil, banner: nil)
    }

    func testDirectDestinationsWithoutVisibleChannels() throws {
        var state = ClientState(
            server: ServerInfo(
                id: "server", name: "Server", description: nil, version: "1", hasPassword: false,
                allowNewUsers: true, logo: nil, separateRegistration: false),
            me: Me(id: 1, identity: "me", mustChangePassword: false, totpEnabled: false),
            roles: [], members: [member(1, "Me", .online), member(2, "Sam", .offline)],
            categories: [], channels: [], supportsDirects: false, directs: [], blockedUserIds: [],
            channelPermissions: [], emojis: [], readStates: [], voice: [])
        let peer = ChatDestination.peer(2)
        XCTAssertNil(peer.room(in: state))
        state.supportsDirects = true
        state.directs = [
            DirectSummary(
                id: -9, kind: .groupDirect, name: "Group", memberIds: [1, 2],
                lastMessageAt: nil, createdAt: 1)
        ]
        let draft = try XCTUnwrap(peer.room(in: state))
        XCTAssertNil(draft.id)
        XCTAssertEqual(draft.name, "Sam")
        state.directs.append(
            DirectSummary(
                id: -8, kind: .direct, name: nil, memberIds: [1, 2],
                lastMessageAt: 2, createdAt: 2))
        XCTAssertEqual(peer.room(in: state)?.id, -8)
        XCTAssertEqual(ChatDestination.group(-9).room(in: state)?.name, "Group")
        XCTAssertEqual(state.directs[0].lastActivity, Date(timeIntervalSince1970: 0.001))
        state.directs[0].lastMessageAt = 5000
        XCTAssertEqual(state.directs[0].lastActivity, Date(timeIntervalSince1970: 5))
        state.members[1].banned = true
        XCTAssertEqual(peer.room(in: state)?.topic, "Banned")
        XCTAssertEqual(peer.sendRestriction(in: state).reason, "Sam is banned from this server.")
        XCTAssertNil(peer.sendRestriction(in: state).unblock)
        state.blockedUserIds = [2]
        XCTAssertEqual(peer.room(in: state)?.topic, "Blocked")
        XCTAssertEqual(peer.sendRestriction(in: state).unblock?.id, 2)
        state.directs.removeFirst()
        XCTAssertNil(ChatDestination.group(-9).room(in: state))
    }

    func testOnlyDirectForbiddenHidesServerReasonAndRetry() {
        let denied = RipcordError.Api(code: .forbidden, message: "Private reason", field: nil, retryAfterMs: nil)
        XCTAssertEqual(MessageFailure(denied, in: .peer(2)), .unavailable)
        XCTAssertEqual(MessageFailure(denied, in: .group(-9)), .unavailable)
        XCTAssertEqual(MessageFailure(denied, in: .channel(5)), .retryable("Private reason"))
        let busy = RipcordError.Api(code: .rateLimited, message: "Slow down", field: nil, retryAfterMs: nil)
        XCTAssertEqual(MessageFailure(busy, in: .peer(2)), .retryable("Slow down"))
    }

    func testRecipientNamesDistinguishAccountsAcrossPresenceGroups() {
        let members = [member(7, "Sam", .online), member(8, "Ava", .offline), member(19, "sam", .away)]
        XCTAssertEqual(members.distinguishingNames().map(\.name), ["Sam #7", "Ava", "sam #19"])
    }

    func testMembersGroupByPresenceSortedByNameWithoutBanned() {
        let groups = MemberGroups([
            member(1, "sam", .online), member(2, "Ava", .online), member(3, "Ben", .away),
            member(4, "cleo", .idle), member(5, "Dan", .offline), member(6, "eve", .unknown),
            member(7, "Ann", .online, banned: true),
        ])
        XCTAssertEqual(groups.online.map(\.name), ["Ava", "sam"])
        XCTAssertEqual(groups.away.map(\.name), ["Ben", "cleo"])
        XCTAssertEqual(groups.offline.map(\.name), ["Dan", "eve"])
    }
}
