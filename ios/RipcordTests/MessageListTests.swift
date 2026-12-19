import SwiftUI
import XCTest

@testable import Ripcord

final class MessageListTests: XCTestCase {
    private func message(_ id: Int64, _ content: String? = nil, edited: Bool = false) -> Message {
        Message(
            id: id, channelId: 1, userId: 2, content: content ?? "m\(id)", editable: true,
            createdAt: id * 1000, updatedAt: edited ? id * 1000 + 1 : nil, files: [], reactions: [],
            preview: nil)
    }

    /// A page of `ids`, given oldest first; the server sends pages newest
    /// first.
    private func page(_ ids: [Int64], next: String?) -> MessagePage {
        MessagePage(messages: ids.reversed().map { message($0) }, nextCursor: next)
    }

    func testOlderPagesPrependOldestFirstWithoutDuplicates() {
        var list = MessageList()
        list.mergeNewest(page([4, 5, 6], next: "c1"))
        XCTAssertEqual(list.messages.map(\.id), [4, 5, 6])
        XCTAssertEqual(list.olderCursor, "c1")

        // A message from the newest page again, as when history shifts
        // between requests.
        list.prependOlder(page([2, 3, 4], next: "c2"))
        XCTAssertEqual(list.messages.map(\.id), [2, 3, 4, 5, 6])
        XCTAssertEqual(list.olderCursor, "c2")

        list.prependOlder(page([1], next: nil))
        XCTAssertEqual(list.messages.map(\.id), [1, 2, 3, 4, 5, 6])
        XCTAssertFalse(list.hasOlder)
    }

    func testLiveEventsInsertEditAndDelete() {
        var list = MessageList()
        list.mergeNewest(page([4, 5, 6], next: "c1"))

        list.apply(.created(message: message(9)))
        // Arrives after 9, but was sent first.
        list.apply(.created(message: message(8)))
        // The send's result, then its event.
        list.apply(.created(message: message(9)))
        // Older than the loaded history: its page brings it.
        list.apply(.created(message: message(3)))
        XCTAssertEqual(list.messages.map(\.id), [4, 5, 6, 8, 9])

        list.apply(.updated(message: message(5, "fixed", edited: true)))
        // Not loaded, so not added.
        list.apply(.updated(message: message(2, "elsewhere", edited: true)))
        list.apply(.deleted(id: 4, channelId: 1))
        XCTAssertEqual(list.messages.map(\.id), [5, 6, 8, 9])
        XCTAssertEqual(list.messages.first?.content, "fixed")
        XCTAssertNotNil(list.messages.first?.updatedAt)
    }

    func testLateSendResultDoesNotUndoPreviewUpdate() {
        var list = MessageList()
        let sent = message(1, "https://example.org/track")
        var updated = sent
        updated.preview = LinkPreview(
            url: sent.content, title: "Track alerts", siteName: nil, description: nil,
            image: nil, video: false)
        list.apply(.created(message: sent))
        list.apply(.updated(message: updated))
        list.apply(.created(message: sent))
        XCTAssertEqual(list.messages, [updated])

        list.apply(.updated(message: sent))
        XCTAssertEqual(list.messages, [sent])
    }

    func testReloadCatchesUpAndKeepsHistoryThatJoinsIt() {
        var list = MessageList()
        list.mergeNewest(page([4, 5, 6], next: "c1"))
        list.prependOlder(page([2, 3], next: "c2"))
        list.apply(.created(message: message(7)))
        list.reloadStarted()
        // Arrived live while the reload was in flight, after the server
        // answered it.
        list.apply(.created(message: message(10)))

        // While away, 7 was deleted, 6 edited, and 8 and 9 sent.
        var newest = page([6, 8, 9], next: "c3")
        newest.messages[2] = message(6, "edited while away", edited: true)
        list.mergeNewest(newest)

        XCTAssertEqual(list.messages.map(\.id), [2, 3, 4, 5, 6, 8, 9, 10])
        XCTAssertEqual(list.messages.first { $0.id == 6 }?.content, "edited while away")
        // Older pages continue from where they left off.
        XCTAssertEqual(list.olderCursor, "c2")
    }

    func testReloadAfterAGapStartsOver() {
        var list = MessageList()
        list.mergeNewest(page([4, 5, 6], next: "c1"))
        list.mergeNewest(page([20, 21, 22], next: "c9"))
        XCTAssertEqual(list.messages.map(\.id), [20, 21, 22])
        XCTAssertEqual(list.olderCursor, "c9")

        // A page that reaches the channel's start holds everything.
        list.mergeNewest(page([1, 20, 21, 22], next: nil))
        XCTAssertEqual(list.messages.map(\.id), [1, 20, 21, 22])
        XCTAssertFalse(list.hasOlder)
    }

    /// A live message newer than the gap must not make the page look joined
    /// to the old history.
    func testReloadAfterAGapIgnoresLiveMessagesInThePagesRange() {
        var list = MessageList()
        list.mergeNewest(page(Array(11...60), next: "c1"))
        // 100 messages arrive while offline, then 161 live before the
        // reload's page returns.
        list.reloadStarted()
        list.apply(.created(message: message(161)))
        list.mergeNewest(page(Array(112...161), next: "c112"))

        XCTAssertEqual(list.messages.map(\.id), Array(112...161))
        XCTAssertEqual(list.olderCursor, "c112")
    }

    func testEventsDuringAReloadApplyOverItsPage() {
        var list = MessageList()
        list.mergeNewest(page([4, 5, 6], next: "c1"))
        list.reloadStarted()
        // The server answered the reload before these happened.
        list.apply(.deleted(id: 5, channelId: 1))
        list.apply(.updated(message: message(6, "edited", edited: true)))
        list.apply(.created(message: message(7)))
        // Reactions and attachments change without an edit.
        var reacted = message(4)
        reacted.reactions = [Reaction(userId: 3, emoji: "👍", createdAt: 1)]
        list.apply(.updated(message: reacted))
        list.mergeNewest(page([4, 5, 6], next: "c1"))

        XCTAssertEqual(list.messages.map(\.id), [4, 6, 7])
        XCTAssertEqual(list.messages[1].content, "edited")
        XCTAssertEqual(list.messages[0].reactions.map(\.emoji), ["👍"])

        // A later reload does not replay them again.
        list.mergeNewest(page([4, 5, 6, 7], next: "c1"))
        XCTAssertEqual(list.messages.map(\.id), [4, 5, 6, 7])
    }

    /// After a channel's attachment links are signed again, older loaded
    /// pages hold links that stopped working, so they go.
    func testStartingOverDropsOlderHistoryThatJoinsThePage() {
        var list = MessageList()
        list.mergeNewest(page([4, 5, 6], next: "c1"))
        list.prependOlder(page([2, 3], next: "c2"))
        list.reloadStarted(startingOver: true)
        list.mergeNewest(page([4, 5, 6], next: "c1"))
        XCTAssertEqual(list.messages.map(\.id), [4, 5, 6])
        XCTAssertEqual(list.olderCursor, "c1")

        // The next reload keeps what joins it again.
        list.prependOlder(page([2, 3], next: "c2"))
        list.reloadStarted()
        list.mergeNewest(page([4, 5, 6], next: "c1"))
        XCTAssertEqual(list.messages.map(\.id), [2, 3, 4, 5, 6])
    }

    func testDirectReloadDropsDeletedTailAndReplaysLiveArrivals() {
        var list = MessageList()
        list.mergeNewest(page([-4, -3, -2], next: nil))
        list.reloadStarted()
        list.apply(.created(message: message(-1)))
        list.mergeNewest(page([-4, -3], next: nil))
        XCTAssertEqual(list.messages.map(\.id), [-4, -3, -1])
    }

    func testEmptyChannelIsLoadedWithNothingOlder() {
        var list = MessageList()
        XCTAssertFalse(list.loaded)
        list.mergeNewest(page([], next: nil))
        XCTAssertTrue(list.loaded)
        XCTAssertTrue(list.messages.isEmpty)
        XCTAssertFalse(list.hasOlder)
    }

    @MainActor
    func testLateFailureCannotOfferRetryForAnotherOperationWithIdenticalText() {
        let draft = ChatDraft()
        draft.input = "Same text"
        let send = draft.revision
        draft.editing = message(1, "Same text")
        draft.retryRevision = send
        XCTAssertFalse(draft.showRetry)

        let firstEdit = draft.revision
        draft.editing = message(2, "Same text")
        draft.retryRevision = firstEdit
        XCTAssertFalse(draft.showRetry)

        let secondEdit = draft.revision
        draft.editing = nil
        draft.retryRevision = secondEdit
        XCTAssertFalse(draft.showRetry)
    }

    @MainActor
    func testChangingInputBeforeOrAfterFailureInvalidatesRetry() {
        let draft = ChatDraft()
        draft.input = "Original draft"
        let send = draft.revision
        draft.input = "New draft"
        draft.retryRevision = send
        XCTAssertFalse(draft.showRetry)
        draft.retryRevision = draft.revision
        XCTAssertTrue(draft.showRetry)
        draft.input = "Different draft"
        XCTAssertFalse(draft.showRetry)

        draft.editing = message(1)
        let edit = draft.revision
        draft.input = "New edit"
        draft.retryRevision = edit
        XCTAssertFalse(draft.showRetry)
        draft.retryRevision = draft.revision
        XCTAssertTrue(draft.showRetry)
        draft.input = "Different edit"
        XCTAssertFalse(draft.showRetry)
    }

    func testTokensRenderAsReadableText() throws {
        let text = MessageText.attributed(
            "Hi <@12>, <@99> and <:old:3><:gone:9>\n**done** `x_y`",
            names: [12: "Sam *Ops*"], emojis: [3: "party"])
        XCTAssertEqual(
            String(text.characters), "Hi @Sam *Ops*, @unknown user and :party::gone:\ndone x_y")
        // A mention is bold, and the name's Markdown characters stay literal.
        let mention = try XCTUnwrap(text.range(of: "@Sam *Ops*"))
        XCTAssertEqual(text[mention].runs.count, 1)
        XCTAssertEqual(text[mention].inlinePresentationIntent, .stronglyEmphasized)
        XCTAssertEqual(text[mention].swiftUI.foregroundColor, RipcordTheme.palette.mention)
        XCTAssertEqual(text[mention].swiftUI.backgroundColor, RipcordTheme.palette.mentionTag)
    }

    func testMentionHighlightUsesTokenIdentityAndSkipsCode() throws {
        let text = MessageText.attributed(
            "**@Sam** `<@2>` \\<@4\\> *<@12><@3>* [notes](https://example.org)",
            names: [2: "Sam", 12: "Sam", 3: "Jo"], emojis: [:])
        XCTAssertEqual(String(text.characters), "@Sam <@2> <@4> @Sam@Jo notes")
        XCTAssertFalse(MessageText.mentions(2, in: text))
        XCTAssertFalse(MessageText.mentions(4, in: text))
        XCTAssertFalse(MessageText.mentions(nil, in: text))
        XCTAssertTrue(MessageText.mentions(12, in: text))
        XCTAssertTrue(MessageText.mentions(3, in: text))
        let typedName = try XCTUnwrap(text.range(of: "@Sam"))
        XCTAssertNil(text[typedName].swiftUI.backgroundColor)
        let jo = try XCTUnwrap(text.range(of: "@Jo"))
        XCTAssertEqual(text[jo].inlinePresentationIntent, [.emphasized, .stronglyEmphasized])
        let notes = try XCTUnwrap(text.range(of: "notes"))
        XCTAssertEqual(text[notes].link?.absoluteString, "https://example.org")
    }
}
