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

    func testPairReactionsAllowWithdrawalWithoutGrantingNewReactions() {
        let mine = ReactionChip(emoji: "👍", count: 2, reacted: true)
        let theirs = ReactionChip(emoji: "👍", count: 1, reacted: false)
        XCTAssertEqual(mine.action(in: .peer(3), canReact: false, canRetract: true), .withdraw)
        XCTAssertNil(theirs.action(in: .peer(3), canReact: false, canRetract: true))
        XCTAssertNil(mine.action(in: .peer(3), canReact: false, canRetract: false))
        XCTAssertEqual(mine.action(in: .peer(3), canReact: true, canRetract: false), .withdraw)
        XCTAssertEqual(theirs.action(in: .peer(3), canReact: true, canRetract: false), .toggle)
        XCTAssertEqual(mine.action(in: .group(-4), canReact: true, canRetract: false), .toggle)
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

    private func chatState() -> ClientState {
        ClientState(
            server: ServerInfo(
                id: "server", name: "Server", description: nil, version: "1", hasPassword: false,
                allowNewUsers: true, logo: nil, separateRegistration: false),
            me: Me(id: 1, identity: "me", mustChangePassword: false, totpEnabled: false),
            roles: [], members: [member(1, "Me", .online), member(2, "Sam", .offline)],
            categories: [], channels: [], supportsDirects: false, directs: [], blockedUserIds: [],
            channelPermissions: [], emojis: [], readStates: [], voice: [])
    }

    func testChannelSectionsKeepOnlyReadableTextAndJoinableVoice() {
        func channel(_ id: Int64, _ kind: ChannelKind, _ category: Int64?) -> Channel {
            Channel(id: id, kind: kind, name: "Room \(id)", topic: nil, private: true, position: id,
                    categoryId: category, voiceBitrate: 96000, voiceDtx: false)
        }
        var state = chatState()
        state.categories = [
            Category(id: 4, name: "Hidden", position: 1),
            Category(id: 3, name: "Voice", position: 2),
            Category(id: 2, name: "Mixed", position: 3),
            Category(id: 1, name: "Empty", position: 4),
        ]
        // Hidden channels are absent from the server snapshot. Text needs no send grant.
        state.channels = [channel(10, .voice, 3), channel(11, .text, 2), channel(12, .voice, 2),
                          channel(13, .text, nil), channel(14, .voice, nil)]
        let restricted = state.channelSections { _ in false }
        XCTAssertEqual(restricted.map(\.category?.id), [nil, 2])
        XCTAssertEqual(restricted.map { $0.channels.map(\.id) }, [[13], [11]])
        let granted = state.channelSections { $0 != 12 }
        XCTAssertEqual(granted.map(\.category?.id), [nil, 3, 2])
        XCTAssertEqual(granted.map { $0.channels.map(\.id) }, [[13, 14], [10], [11]])
        state.channels.removeAll { $0.kind == .text }
        XCTAssertTrue(state.channelSections { _ in false }.isEmpty)
    }

    func testOpenVoiceRoomSurvivesBecomingPublicButNotJoinLoss() {
        var state = chatState()
        state.channels = [Channel(id: 7, kind: .voice, name: "Stage", topic: nil, private: true, position: 0,
                                  categoryId: nil, voiceBitrate: 96000, voiceDtx: false)]
        state.channelPermissions = [ChannelAccess(channelId: 7, permissions: [.viewChannel, .join])]
        XCTAssertTrue(state.keepsChannelOpen(7, canJoinVoice: true))
        state.channelPermissions[0].permissions = [.viewChannel]
        XCTAssertFalse(state.keepsChannelOpen(7, canJoinVoice: true))

        state.channelPermissions = []
        XCTAssertTrue(state.keepsChannelOpen(7, canJoinVoice: true))
        XCTAssertFalse(state.keepsChannelOpen(7, canJoinVoice: false))
        state.channels[0].private = false
        XCTAssertTrue(state.keepsChannelOpen(7, canJoinVoice: true))
        state.channels = []
        XCTAssertFalse(state.keepsChannelOpen(7, canJoinVoice: true))
    }

    func testWelcomeOmitsRepeatedChannelNamesButKeepsDistinctTopics() {
        func welcome(_ topic: String?) -> String? {
            ChatRoom(id: 1, name: "General Text 2", topic: topic, memberIds: nil).welcomeTopic
        }
        XCTAssertNil(welcome(nil))
        XCTAssertNil(welcome(" \n"))
        XCTAssertNil(welcome("general TEXT 2"))
        XCTAssertNil(welcome("General text channel 2"))
        XCTAssertEqual(welcome("General text channel 2 rules"), "General text channel 2 rules")
        XCTAssertEqual(welcome("  Pictures and files  "), "Pictures and files")
    }

    func testCompactInboxKeepsUnreadAlongsideSixRecentReadConversations() {
        var state = chatState()
        state.directs = (1...9).map { n in
            DirectSummary(id: -n, kind: .groupDirect, name: nil, memberIds: [1, 2],
                          lastMessageAt: nil, createdAt: 10 - n)
        }
        state.readStates = [
            ReadState(channelId: -1, lastReadMessageId: nil, unreadCount: 1),
            ReadState(channelId: -8, lastReadMessageId: -12, unreadCount: 0),
            ReadState(channelId: -9, lastReadMessageId: nil, unreadCount: 100),
            ReadState(channelId: 1, lastReadMessageId: nil, unreadCount: 42),
        ]
        XCTAssertEqual(state.directUnread, [-1: 1, -9: 100])
        XCTAssertEqual(state.compactInbox(unread: state.directUnread).map(\.id), [-1, -2, -3, -4, -5, -6, -7, -9])
    }

    func testLockedRecipientsCountTowardsLimitButCannotStartAGroupAlone() {
        let state = chatState()
        func recipients(_ picked: [Int64]) -> DirectRecipients {
            DirectRecipients(state: state, including: Array(1...9), picked: picked, name: "")
        }
        let fixed = recipients([])
        XCTAssertFalse(fixed.full)
        XCTAssertFalse(fixed.valid)
        let last = recipients([10])
        XCTAssertEqual(last.selected, Set(2...10))
        XCTAssertTrue(last.full)
        XCTAssertTrue(last.valid)
        XCTAssertFalse(recipients([10, 11]).valid)
    }

    func testOnlyMatchingGroupsSuggestAnOptionalName() {
        var state = chatState()
        state.directs = [DirectSummary(id: -1, kind: .groupDirect, name: "Planning", memberIds: [1, 2, 3],
                                       lastMessageAt: nil, createdAt: 1)]
        func recipients(_ picked: [Int64], name: String = "") -> DirectRecipients {
            DirectRecipients(state: state, including: nil, picked: picked, name: name)
        }
        XCTAssertFalse(recipients([]).valid)
        XCTAssertFalse(recipients([2]).group)
        XCTAssertTrue(recipients([2]).valid)
        XCTAssertTrue(recipients([2, 4]).group)
        XCTAssertFalse(recipients([2, 4]).suggestName)
        XCTAssertTrue(recipients([3, 2]).suggestName)
        XCTAssertTrue(recipients([3, 2]).valid)
        XCTAssertFalse(recipients([3, 2], name: "Other").suggestName)
        XCTAssertTrue(recipients([3, 2], name: String(repeating: "a", count: 64)).valid)
        XCTAssertFalse(recipients([3, 2], name: String(repeating: "a", count: 65)).valid)
    }

    func testDirectDestinationsWithoutVisibleChannels() throws {
        var state = chatState()
        var directory = MemberDirectory(state.members)
        let peer = ChatDestination.peer(2)
        XCTAssertNil(peer.room(in: state, directory: directory))
        state.supportsDirects = true
        state.directs = [
            DirectSummary(
                id: -9, kind: .groupDirect, name: "Group", memberIds: [1, 2],
                lastMessageAt: nil, createdAt: 1)
        ]
        let draft = try XCTUnwrap(peer.room(in: state, directory: directory))
        XCTAssertNil(draft.id)
        XCTAssertEqual(draft.name, "Sam")
        state.directs.append(
            DirectSummary(
                id: -8, kind: .direct, name: nil, memberIds: [1, 2],
                lastMessageAt: 2, createdAt: 2))
        XCTAssertEqual(peer.room(in: state, directory: directory)?.id, -8)
        XCTAssertEqual(ChatDestination.group(-9).room(in: state, directory: directory)?.name, "Group")
        XCTAssertEqual(state.directs[0].lastActivity, Date(timeIntervalSince1970: 0.001))
        state.directs[0].lastMessageAt = 5000
        XCTAssertEqual(state.directs[0].lastActivity, Date(timeIntervalSince1970: 5))
        state.members[1].banned = true
        directory = MemberDirectory(state.members)
        XCTAssertEqual(peer.room(in: state, directory: directory)?.topic, "Banned")
        let restriction = peer.sendRestriction(in: state, directory: directory)
        XCTAssertEqual(restriction.reason, "Sam is banned from this server.")
        XCTAssertNil(restriction.unblock)
        state.blockedUserIds = [2]
        XCTAssertEqual(peer.room(in: state, directory: directory)?.topic, "Blocked")
        XCTAssertEqual(peer.sendRestriction(in: state, directory: directory).unblock?.id, 2)
        state.directs.removeFirst()
        XCTAssertNil(ChatDestination.group(-9).room(in: state, directory: directory))
    }

    func testOnlyDirectForbiddenHidesServerReasonAndRetry() {
        let denied = RipcordError.Api(code: .forbidden, message: "Private reason", field: nil, retryAfterMs: nil)
        XCTAssertEqual(MessageFailure(denied, in: .peer(2)), .unavailable)
        XCTAssertEqual(MessageFailure(denied, in: .group(-9)), .unavailable)
        XCTAssertEqual(MessageFailure(denied, in: .channel(5)), .retryable("Private reason"))
        let busy = RipcordError.Api(code: .rateLimited, message: "Slow down", field: nil, retryAfterMs: nil)
        XCTAssertEqual(MessageFailure(busy, in: .peer(2)), .retryable("Slow down"))
    }

    func testDuplicateNamesMatchAcrossRecipientsInboxTitleAndUnblock() {
        var state = chatState()
        state.supportsDirects = true
        state.members += [member(8, "Ava", .online), member(19, "sam", .away)]
        state.blockedUserIds = [2, 19]
        let directory = MemberDirectory(state.members)
        XCTAssertEqual(directory.all.map(\.name), ["Me", "Sam #2", "Ava", "sam #19"])
        for (id, name) in [(Int64(2), "Sam #2"), (Int64(19), "sam #19")] {
            let pair = DirectSummary(
                id: -id, kind: .direct, name: nil, memberIds: [1, id], lastMessageAt: 2, createdAt: 1)
            state.directs.append(pair)
            XCTAssertEqual(pair.title(excluding: state.me.id, directory: directory), name)
            let peer = ChatDestination.peer(id)
            XCTAssertEqual(peer.room(in: state, directory: directory)?.name, name)
            let restriction = peer.sendRestriction(in: state, directory: directory)
            XCTAssertEqual(restriction.reason, "You blocked \(name).")
            XCTAssertEqual(restriction.unblock?.name, name)
            XCTAssertEqual(restriction.unblock?.id, id)
        }
        let group = DirectSummary(
            id: -20, kind: .groupDirect, name: nil, memberIds: [19, 1, 2], lastMessageAt: nil, createdAt: 1)
        state.directs.append(group)
        XCTAssertEqual(group.title(excluding: state.me.id, directory: directory), "sam #19, Sam #2")
        let room = ChatDestination.group(group.id).room(in: state, directory: directory)
        XCTAssertEqual(room?.name, "sam #19, Sam #2")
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
