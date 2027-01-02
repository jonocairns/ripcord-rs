package nz.ripcord

import org.junit.Assert.*
import org.junit.Test
import uniffi.ripcord.*

class HomeNavigationTest {
    private val stage = Channel(9, ChannelKind.VOICE, "Stage", null, true, 0, 3, 64000, true)
    private val text = stage.copy(id = 4, kind = ChannelKind.TEXT, name = "News", categoryId = null)
    private val pair = DirectSummary(-11, ChannelKind.DIRECT, null, listOf(2, 1), null, 0)
    private val group = pair.copy(id = -8, kind = ChannelKind.GROUP_DIRECT)
    private val state = ClientState(
        ServerInfo("id", "Server", null, "1", false, true, null), Me(1, "olive", false, false),
        emptyList(), listOf(Member(2, "Ava", null, null, emptyList(), false, PresenceStatus.ONLINE, 0, null, null)),
        listOf(Category(3, "Games", 0)), listOf(stage, text), true, listOf(group, pair), emptyList(),
        listOf(ChannelAccess(9, listOf(ChannelPermission.VIEW_CHANNEL, ChannelPermission.JOIN))),
        emptyList(), emptyList(), emptyList(),
    )

    @Test fun compactInboxKeepsAllUnreadAndSixOtherConversationsInActivityOrder() {
        val rows = (1L..9L).map { group.copy(id = -it) }
        val reads = listOf(ReadState(-2, null, 4), ReadState(-6, null, 0), ReadState(-9, null, 1))
        assertEquals(listOf(-1L, -2L, -3L, -4L, -5L, -6L, -7L, -9L),
            rows.compactInbox(reads.associateBy { it.channelId }).map { it.id })
    }

    @Test fun aNotificationOpensThePairOrGroupAndLeavingElsewhereRemovesDetailsUnderACall() {
        val nav = HomeNavigation()
        nav.openChannel(pair.id, state) { false }
        assertEquals(ChatDestination.Peer(2), nav.chat)
        nav.openChannel(group.id, state) { false }
        assertEquals(ChatDestination.Group(group.id), nav.chat)
        nav.page = HomePage.Members
        nav.openChannel(stage.id, state) { true }
        nav.reconcile(state.copy(directs = listOf(pair)), true)
        assertEquals(stage.id, nav.call)
        nav.back()
        assertTrue(nav.home)
        assertEquals(HomeTab.Messages, nav.tab)
        nav.reconcile(state.copy(supportsDirects = false, directs = emptyList()), true)
        assertEquals(HomeTab.Channels, nav.tab)
    }

    @Test fun losingJoinHidesEmptyCategoriesAndClosesVoiceButNotDuringPublicTransition() {
        val nav = HomeNavigation()
        nav.openChannel(stage.id, state) { false }
        assertTrue(nav.home)
        assertEquals(listOf(null to listOf(text)), state.channelSections { false })
        assertEquals(listOf(text, stage), state.channelSections { true }.flatMap { it.second })
        nav.openChannel(stage.id, state) { true }
        nav.reconcile(state.copy(channelPermissions = emptyList()), true)
        assertEquals(stage.id, nav.call)
        val lostJoin = state.copy(channelPermissions = listOf(ChannelAccess(9, listOf(ChannelPermission.VIEW_CHANNEL))))
        nav.reconcile(lostJoin, true)
        assertTrue(nav.home)
        nav.preview = VoicePreview(stage.id, 2)
        nav.reconcile(state, false)
        assertNull(nav.preview)
    }
}
