package nz.ripcord

import androidx.compose.ui.text.input.TextFieldValue
import org.junit.Assert.*
import org.junit.Test
import uniffi.ripcord.*

class ChatTest {
    private fun post(id: Long) = Message(id, 1, 2, "post $id", true, 1000, null, emptyList(), emptyList(), null)
    private fun page(vararg ids: Long, next: String? = null) = MessagePage(ids.map(::post), next)

    @Test fun editsAndDeletesRacingOlderPagesSurviveOverlapsAndReconnect() {
        val history = ChatHistory()
        history.merge(page(6, 5, 4, next = "older"))
        history.begin()
        history.apply(MessageEvent.Updated(post(3).copy(content = "edited")))
        history.apply(MessageEvent.Deleted(2, 1))
        history.merge(page(4, 3, 2, 1, next = "oldest"), older = true)
        assertEquals(listOf(6L, 5L, 4L, 3L, 1L), history.messages.map { it.id })
        history.begin()
        history.apply(MessageEvent.Created(post(9)))
        history.apply(MessageEvent.Updated(post(9).copy(content = "latest")))
        history.apply(MessageEvent.Created(post(9)))
        history.apply(MessageEvent.Created(post(8)))
        history.apply(MessageEvent.Deleted(5, 1))
        history.merge(page(7, 5, 4, next = "new"))
        assertEquals(listOf("latest", "post 8", "post 7", "post 4", "edited", "post 1"), history.messages.map { it.content })
        assertEquals("oldest", history.cursor)
    }

    @Test fun accountDeletionSurvivesStalePagesAndReactionUpdates() {
        val history = ChatHistory()
        val reaction = Reaction(3, "💡", 1)
        val original = post(4).copy(reactions = listOf(reaction, Reaction(7, "🔥", 2)))
        val stale = MessagePage(listOf(original, post(3).copy(userId = 7)), null)
        history.merge(stale)
        history.begin()
        history.removeUsers(setOf(7L))
        assertEquals(listOf(reaction), history.messages.single().reactions)
        history.apply(MessageEvent.Created(post(5).copy(userId = 7)))
        history.merge(stale)
        history.apply(MessageEvent.Updated(original.copy(content = "edited")))
        assertEquals(original.copy(content = "edited", reactions = listOf(reaction)), history.messages.single())
    }

    @Test fun onlySuccessfulNewestPageReenablesReadMarkersAfterRefresh() {
        val history = ChatHistory()
        history.merge(page(3, 2, next = "older"), generation = 1uL)
        history.begin(older = true)
        assertEquals(1uL, history.readGeneration)
        history.merge(page(1), older = true, generation = 2uL)
        assertEquals(1uL, history.readGeneration)
        history.begin()
        assertNull(history.readGeneration)
        history.failed()
        assertTrue(history.loaded)
        assertNull(history.readGeneration)
        history.begin()
        history.merge(page(4, 3), generation = 2uL)
        assertEquals(2uL, history.readGeneration)
    }

    @Test fun gapsInvalidationAndEmptyPagesDiscardStaleRowsAndCursors() {
        val history = ChatHistory()
        history.merge(page(3, 2, 1, next = "stale"))
        history.begin()
        history.apply(MessageEvent.Created(post(32)))
        history.merge(page(32, 31, 30, next = "fresh"))
        assertEquals(listOf(32L, 31L, 30L), history.messages.map { it.id })
        assertEquals("fresh", history.cursor)
        history.clear()
        history.merge(page(33, 32, next = "rotated"))
        assertEquals(listOf(33L, 32L), history.messages.map { it.id })
        history.merge(page())
        assertTrue(history.loaded && history.messages.isEmpty())
        assertNull(history.cursor)
    }

    @Test fun lateSubmissionCannotClearNewInputOrOfferRetryForAnEditWithIdenticalText() {
        val draft = ChatDraft()
        draft.input = TextFieldValue("first")
        val first = draft.begin(0)!!
        assertNull(draft.begin(1))
        draft.input = TextFieldValue("second")
        draft.sent(first)
        assertEquals("second", draft.input.text)
        val second = draft.begin(2)!!
        draft.edit(post(5).copy(content = "second"))
        draft.failed(second, "Failed", retryable = true)
        assertFalse(draft.retry)
        draft.input = TextFieldValue("revised")
        val edit = draft.begin(3)!!
        assertEquals(5L, edit.edit)
        draft.failed(edit, "Not found", retryable = true)
        assertTrue(draft.retry)
        draft.edit(null)
        assertFalse(draft.retry)
        assertEquals("second", draft.input.text)
    }

    @Test fun pairDraftSurvivesFirstContactButDoesNotLeakIntoATwoPersonGroup() {
        val pair = ChatDestination.Peer(2)
        val group = ChatDestination.Group(-2)
        val two = DirectSummary(-2, ChannelKind.GROUP_DIRECT, null, listOf(1L, 2L), null, 1)
        val state = ClientState(
            ServerInfo("id", "Test", null, "1", false, true, null), Me(1, "me", false, false), emptyList(),
            listOf(Member(2, "Sam", null, null, emptyList(), false, PresenceStatus.ONLINE, 0, null, null)),
            emptyList(), emptyList(), true, listOf(two), emptyList(), emptyList(), emptyList(), emptyList(), emptyList(),
        )
        val drafts = ChatDrafts()
        drafts[pair].input = TextFieldValue("private")
        assertNull(pair.channelId(state))
        assertEquals("", drafts[group].input.text)
        drafts[group].input = TextFieldValue("shared")
        val arrived = state.copy(directs = listOf(two, two.copy(id = -3, kind = ChannelKind.DIRECT)))
        drafts.retain(arrived)
        assertEquals(-3L, pair.channelId(arrived))
        assertEquals("private", drafts[pair].input.text)
        assertEquals("shared", drafts[group].input.text)
        drafts.retain(arrived.copy(directs = arrived.directs.drop(1)))
        assertEquals("", drafts[group].input.text)
        assertEquals("private", drafts[pair].input.text)
    }
}
