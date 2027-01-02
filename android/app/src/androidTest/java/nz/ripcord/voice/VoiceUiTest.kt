package nz.ripcord.voice

import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import nz.ripcord.RipcordTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.ripcord.VoiceSource

class VoiceUiTest {
    @get:Rule val ui = createAndroidComposeRule<ComponentActivity>()
    private val room = VoiceRoom(7, "Lounge", listOf(VoiceFace(2, "Tone", camera = true, screen = true)),
        CallState(), connected = true, canJoin = true, canSpeak = true)

    @Test fun barKeepsStopActionsSeparateAndHidesUnavailableRoutes() {
        var call by mutableStateOf(CallState(channelId = 7, sources = listOf(VoiceSource.MICROPHONE),
            deafened = true, speakerOn = true, camera = CameraState(front = false, live = true),
            screen = ScreenState(ScreenState.Phase.LIVE)))
        val events = mutableListOf<String>()
        ui.setContent {
            RipcordTheme {
                CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 1.6f)) {
                    Box(Modifier.width(320.dp)) {
                        VoiceBarContent("An unusually long channel name", call, { events.add("open") },
                            { events.add("mic") }, { events.add("hear") }, { events.add("speaker") },
                            { events.add("leave") }, { events.add("camera") }, { events.add("screen") })
                    }
                }
            }
        }
        ui.onNodeWithContentDescription("Screen live. Stop sharing").performClick()
        listOf("Stop sharing camera", "Switch to earpiece", "Unmute", "Undeafen", "Leave voice").forEach {
            ui.onNodeWithContentDescription(it).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
                .assertHeightIsAtLeast(48.dp).performClick()
        }
        assertEquals(listOf("screen", "camera", "speaker", "mic", "hear", "leave"), events)
        ui.runOnIdle { call = CallState(channelId = 7) }
        ui.onNodeWithContentDescription("Listen only", substring = true).performClick()
        ui.onNodeWithContentDescription("Unmute").assertDoesNotExist()
        ui.onNodeWithContentDescription("Mute").assertDoesNotExist()
        ui.onNodeWithContentDescription("Switch to", substring = true).assertDoesNotExist()
        ui.onNodeWithContentDescription("Stop sharing camera").assertDoesNotExist()
        assertEquals("open", events.last())
    }

    @Test fun joinChoicesRespectSeatPermissionsAndPendingJoin() {
        var current by mutableStateOf(room)
        var muted by mutableStateOf(true)
        var joinedMuted: Boolean? = null
        ui.setContent {
            RipcordTheme {
                VoiceRoomContent(current, null, JoinChoice(muted, { muted = it }, { joinedMuted = muted }),
                    {}, {}, {}, {}, {})
            }
        }
        ui.onNodeWithText("Muted").assertIsSelected()
        ui.onNodeWithText("Mic on").performClick().assertIsSelected()
        ui.onNodeWithText("Join Lounge").performClick()
        assertEquals(false, joinedMuted)
        ui.runOnIdle { current = room.copy(call = CallState(joiningChannel = 7)) }
        ui.onNodeWithText("Joining…").assertIsNotEnabled()
        ui.onNodeWithText("Mic on").assertIsNotEnabled()
        ui.onNodeWithContentDescription("Cancel join").assertHasClickAction()
        ui.runOnIdle { current = room.copy(canSpeak = false, connected = false, call = CallState(channelId = 9)) }
        ui.onNodeWithText("Listen only").assertIsDisplayed()
        ui.onNodeWithText("Mic on").assertDoesNotExist()
        ui.onNodeWithText("Switch to Lounge").assertIsNotEnabled()
    }

    @Test fun localMuteBelongsToTheSelectedParticipantInThisCallOnly() {
        var current by mutableStateOf(room.copy(call = CallState(channelId = 7)))
        var selected by mutableStateOf<Long?>(null)
        var muted: Long? = null
        ui.setContent {
            RipcordTheme {
                VoiceRoomContent(current, selected, JoinChoice(true, {}, {}), { selected = it }, { muted = it }, {}, {}, {})
            }
        }
        ui.onNodeWithContentDescription("Tone, Camera on, Sharing screen").performClick()
        ui.onNodeWithText("Mute for me").performClick()
        assertEquals(2L, muted)
        ui.runOnIdle { current = room }
        ui.onNodeWithText("Mute for me").assertDoesNotExist()
        ui.runOnIdle { current = room.copy(faces = emptyList()) }
        ui.onNodeWithText("No one here yet.").assertIsDisplayed()
    }

    @Test fun rosterScrollsPastVideoAtLargeFontScale() {
        val screen = VoiceRules.Video(2, VoiceRules.Feed.SCREEN)
        val current = room.copy(faces = room.faces + VoiceFace(3, "Tess", audio = Audio.Deafened),
            call = CallState(channelId = 7, watching = screen, sources = listOf(VoiceSource.CAMERA, VoiceSource.SCREEN_SHARE)))
        ui.setContent {
            RipcordTheme {
                CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 1.6f)) {
                    Box(Modifier.width(320.dp).height(500.dp)) {
                        VoiceChannelContent(current, JoinChoice(true, {}, {}), mapOf(2L to "Tone"), false,
                            {}, {}, {}, {}, {}, {}, video = {}, preview = null)
                    }
                }
            }
        }
        ui.onNodeWithContentDescription("Tess, Deafened").performScrollTo().assertIsDisplayed().assertHeightIsAtLeast(48.dp)
    }

    @Test fun sharingWaitsForConnectionAndFlipsTheSelectedLens() {
        var call by mutableStateOf(CallState(channelId = 7, reconnecting = true,
            sources = listOf(VoiceSource.CAMERA, VoiceSource.SCREEN_SHARE)))
        ui.setContent {
            RipcordTheme {
                VoiceChannelContent(room.copy(call = call), JoinChoice(true, {}, {}), emptyMap(), false, {}, {},
                    onShareCamera = { call = call.copy(camera = CameraState(front = it, live = true)) },
                    onShareScreen = { call = call.copy(screen = ScreenState(ScreenState.Phase.STARTING)) },
                    onWatch = {}, onStopWatching = {}, video = null, preview = {})
            }
        }
        ui.onNodeWithText("Share camera").assertIsNotEnabled()
        ui.onNodeWithText("Share screen").assertIsNotEnabled()
        ui.runOnIdle { call = call.copy(reconnecting = false) }
        ui.onNodeWithText("Share camera").performClick()
        ui.onNodeWithText("Share rear camera").performClick()
        ui.onNodeWithText("Rear camera").assertIsDisplayed()
        ui.onNodeWithContentDescription("Flip camera").performClick()
        ui.onNodeWithText("Front camera").assertIsDisplayed()
        ui.onNodeWithText("Share screen").performClick()
        ui.onNodeWithText("Share screen").assertDoesNotExist()
        ui.onNodeWithContentDescription("Your camera preview").assertIsDisplayed()
    }

    @Test fun backMinimisesWithoutStoppingAndTheSamePersonCanShareTwoFeeds() {
        val screen = VoiceRules.Video(2, VoiceRules.Feed.SCREEN)
        val camera = VoiceRules.Video(2, VoiceRules.Feed.CAMERA)
        var current by mutableStateOf(room.copy(call = CallState(channelId = 7, videos = listOf(screen, camera))))
        var expanded by mutableStateOf(false)
        var stopped = false
        ui.setContent {
            RipcordTheme {
                VoiceChannelContent(current, JoinChoice(true, {}, {}), mapOf(2L to "Tone"), expanded, { expanded = it },
                    onBack = { error("Unexpected route pop") }, onShareCamera = {}, onShareScreen = {},
                    onWatch = { current = current.copy(call = current.call.copy(watching = it)) },
                    onStopWatching = { stopped = true }, video = {}, preview = null)
            }
        }
        ui.onNodeWithContentDescription("Watch Tone’s screen").performClick()
        ui.onNodeWithContentDescription("Watch Tone’s camera").assertExists()
        ui.onNodeWithContentDescription("Watch Tone’s screen").assertDoesNotExist()
        ui.onNodeWithContentDescription("Expand Tone’s screen").performClick()
        ui.onNodeWithContentDescription("Minimise Tone’s screen").assertIsDisplayed()
        ui.runOnIdle { ui.activity.onBackPressedDispatcher.onBackPressed() }
        ui.onNodeWithContentDescription("Expand Tone’s screen").assertIsDisplayed()
        assertEquals(false, stopped)
        ui.onNodeWithContentDescription("Stop watching").performClick()
        assertEquals(true, stopped)
    }
}
