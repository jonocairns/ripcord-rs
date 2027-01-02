package nz.ripcord

import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.ripcord.*

class PushAlertTest {
    private val data = mapOf(
        "serverId" to "home", "userId" to "24", "kind" to "mention",
        "channelId" to "81", "messageId" to "9223372036854775807",
    )
    private val direct = data + mapOf("kind" to "direct-message", "channelId" to "-7", "messageId" to "-12")
    private val voice = data - "messageId" + mapOf("kind" to "voice-activity", "channelId" to "90")
    private val peer = Member(25, "Sam", null, null, listOf(), false, PresenceStatus.AWAY, 0, null, null)
    private val pair = DirectSummary(-7, ChannelKind.DIRECT, null, listOf(24, 25), null, 0)
    private val state = ClientState(
        server = ServerInfo("home", "Home", null, "1", false, false, null),
        me = Me(24, "me", false, false), members = listOf(peer), roles = listOf(), categories = listOf(),
        channels = listOf(
            Channel(81, ChannelKind.TEXT, "chat", null, false, 0, null, 0, false),
            Channel(90, ChannelKind.VOICE, "call", null, true, 1, null, 0, false),
        ),
        supportsDirects = true, directs = listOf(pair), blockedUserIds = listOf(),
        channelPermissions = listOf(), emojis = listOf(), readStates = listOf(), voice = listOf(),
    )
    private val prefs = PushPreferences(true, TextAlertMode.MENTIONS, listOf(), listOf(90))
    private val settings = PushSettings(true, listOf(90), listOf(81), prefs)

    @Test fun parsesOnlyKnownKindsWithCorrectlySignedIds() {
        assertNotNull(PushAlert.parse(voice))
        assertNotNull(PushAlert.parse(direct))
        for (key in data.keys) assertNull(PushAlert.parse(data - key))
        for (invalid in listOf(
            data + ("kind" to "other"), data + ("serverId" to ""), data + ("userId" to "0"),
            data + ("messageId" to "9223372036854775808"), data + ("messageId" to "-12"),
            direct + ("channelId" to "81"), direct + ("messageId" to "12"),
            voice + ("channelId" to "-7"), voice + ("channelId" to "0"),
        )) assertNull(PushAlert.parse(invalid))
    }

    @Test fun tapRequiresCurrentAccountAccessAndTextSelection() {
        val mention = PushAlert.parse(data)!!
        val message = PushAlert.parse(data + ("kind" to "channel-message"))!!
        fun allows(alert: PushAlert, live: ClientState = state, latest: PushSettings = settings) =
            alert.allowed(live, latest) { false }
        fun override(mode: TextAlertMode) = settings.copy(
            preferences = prefs.copy(textOverrides = listOf(TextAlertOverride(81, mode))),
        )
        assertTrue(allows(mention))
        assertFalse(allows(message))
        assertTrue(allows(message, latest = override(TextAlertMode.ALL)))
        assertFalse(allows(mention, latest = override(TextAlertMode.OFF)))
        assertFalse(allows(mention, state.copy(server = state.server.copy(id = "elsewhere"))))
        assertFalse(allows(mention, state.copy(me = state.me.copy(id = 25))))
        assertFalse(allows(mention, state.copy(me = state.me.copy(mustChangePassword = true))))
        assertFalse(allows(mention, state.copy(channels = listOf())))
        assertFalse(allows(mention, latest = settings.copy(eligibleTextChannelIds = listOf())))
        assertFalse(allows(mention, latest = settings.copy(enabled = false)))
        assertFalse(allows(mention, latest = settings.copy(preferences = null)))
    }

    @Test fun directRequiresMembershipAndAnUnblockedPeerForPairs() {
        val alert = PushAlert.parse(direct)!!
        fun allows(live: ClientState) = alert.allowed(live, settings) { false }
        assertTrue(allows(state))
        assertFalse(allows(state.copy(blockedUserIds = listOf(25))))
        assertFalse(allows(state.copy(members = listOf(peer.copy(banned = true)))))
        assertFalse(allows(state.copy(directs = listOf())))
        val group = pair.copy(kind = ChannelKind.GROUP_DIRECT, memberIds = listOf(24, 25, 26))
        assertTrue(allows(state.copy(directs = listOf(group))))
        assertFalse(allows(state.copy(directs = listOf(group.copy(memberIds = listOf(25, 26))))))
        assertFalse(alert.allowed(state, settings.copy(preferences = prefs.copy(directMessages = false))) { true })
    }

    @Test fun voiceNeedsSelectionEligibilityAndLivePermission() {
        val alert = PushAlert.parse(voice)!!
        assertTrue(alert.allowed(state, settings) { it == 90L })
        assertFalse(alert.allowed(state, settings) { false })
        assertFalse(alert.allowed(state, settings.copy(eligibleVoiceChannelIds = listOf())) { true })
        assertFalse(alert.allowed(state, settings.copy(preferences = prefs.copy(voiceChannelIds = listOf()))) { true })
    }
}
