package nz.ripcord.voice

import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
import nz.ripcord.voice.VoiceRules.Feed
import nz.ripcord.voice.VoiceRules.Video
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.ripcord.VoiceSource

class VoiceRulesTest {
    @Test fun cancelledForegroundStartPromotesBeforeStoppingOrWaitingForItsReplacement() {
        assertEquals(ForegroundStart.PROMOTE_AND_STOP, foregroundStart("first", null))
        assertEquals(ForegroundStart.PROMOTE_AND_WAIT, foregroundStart("first", "second"))
        assertEquals(ForegroundStart.ATTACH, foregroundStart("second", "second"))
    }

    @Test fun mutedJoinCanReserveTheMicTypeWithoutOpeningTheMic() {
        val speaking = CallState(sources = listOf(VoiceSource.MICROPHONE), muteIntent = true)
        assertTrue(speaking.micMuted)
        assertEquals(FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or FOREGROUND_SERVICE_TYPE_MICROPHONE,
            foregroundTypes(speaking.canSpeak, granted = true, visible = true))
        val listener = CallState(sources = listOf(VoiceSource.CAMERA))
        assertTrue(listener.micMuted)
        assertEquals(FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK, foregroundTypes(listener.canSpeak, true, true))
        assertEquals(FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK, foregroundTypes(true, false, true))
        assertEquals(FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK, foregroundTypes(true, true, false))
    }

    @Test fun noticeKeepsMuteAndReconnectIndependent() {
        val live = CallNotice("General Voice", muted = false, reconnecting = false, canSpeak = true, canRecord = true)
        assertEquals("Mute", live.action)
        val reconnect = live.copy(reconnecting = true, muted = true)
        assertEquals("Unmute", reconnect.action)
        assertTrue(reconnect.text.contains("Reconnecting") && reconnect.text.contains("Muted"))
        assertFalse(reconnect.openToUnmute)
        assertTrue(reconnect.copy(canRecord = false).openToUnmute)
        assertNull(reconnect.copy(canSpeak = false).action)
        assertEquals("Joining · Mic on", live.copy(joining = true).text)
        assertEquals("Joining · Muted", live.copy(joining = true, muted = true).text)
    }

    @Test fun neverSubscribeToAnUnrelatedShareOrItsAudio() {
        val screen = Video(27, Feed.SCREEN)
        val camera = Video(27, Feed.CAMERA)
        assertTrue(VoiceRules.subscribe(Feed.MICROPHONE, 45, null, muted = true))
        assertTrue(VoiceRules.subscribe(Feed.SCREEN, 27, screen, false))
        assertFalse(VoiceRules.subscribe(Feed.SCREEN, 27, screen, true))
        assertFalse(VoiceRules.subscribe(Feed.CAMERA, 27, screen, false))
        assertTrue(VoiceRules.subscribe(Feed.CAMERA, 27, camera, false))
        assertTrue(VoiceRules.subscribe(Feed.SCREEN_AUDIO, 27, screen, false))
        assertFalse(VoiceRules.subscribe(Feed.SCREEN_AUDIO, 45, screen, false))
        assertFalse(VoiceRules.subscribe(Feed.SCREEN_AUDIO, 27, camera, false))
        assertFalse(VoiceRules.subscribe(Feed.SCREEN_AUDIO, 27, null, false))
        assertFalse(VoiceRules.subscribe(Feed.OTHER, 27, screen, false))
    }

    @Test fun watchCueRequiresBothSignalsAndDoesNotRepeatAfterReplacements() {
        for (subscribedFirst in listOf(true, false)) {
            val watch = VoiceRules.PendingWatch().apply { publisher = 57L }
            assertNull(watch.confirm(subscribedFirst, !subscribedFirst))
            assertEquals(57L, watch.confirm(true, true))
            assertNull(watch.confirm(true, true))
        }
    }

    @Test fun missingSeatOnlyMeansRemovalOnTheGenerationThatSawIt() {
        val seat = VoiceSeat(11u)
        assertFalse(seat.removed(11u, present = true))
        assertTrue(seat.needsRestore(12u, roomMissing = false, revoked = false, republishExpired = false))
        assertFalse(seat.removed(12u, present = false))
        seat.requested = 12u
        assertFalse(seat.removed(12u, present = false))
        assertFalse(seat.removed(12u, present = true))
        assertTrue(seat.removed(12u, present = false))
    }

    @Test fun restoreDistinguishesAHealthyRoomFromAnExpiredSeatOrRevokedGrant() {
        val seat = VoiceSeat(4u)
        assertFalse(seat.needsRestore(4u, false, false, false))
        assertTrue(seat.needsRestore(4u, true, false, false))
        assertTrue(seat.needsRestore(4u, false, true, false))
        assertTrue(seat.needsRestore(4u, false, false, true))
        val mic = listOf(VoiceSource.MICROPHONE)
        val camera = mic + VoiceSource.CAMERA
        assertTrue(seat.keepRoom(true, mic, camera, false))
        assertFalse(seat.keepRoom(true, camera, mic, false))
        assertFalse(seat.keepRoom(false, mic, mic, false))
        assertFalse(seat.keepRoom(true, mic, mic, true))
    }

    @Test fun mutingDuringFullReconnectWinsOverLateMicRepublish() {
        val open = CallState(sources = listOf(VoiceSource.MICROPHONE))
        assertEquals(MicAction.PUBLISH, open.microphone(true, false, false))
        assertEquals(MicAction.WAIT, open.microphone(false, false, false))
        assertEquals(MicAction.WAIT, open.microphone(true, false, true))
        assertEquals(MicAction.RESUME, open.microphone(true, true, false))
        for (silent in listOf(open.copy(muteIntent = true), open.copy(deafened = true), open.copy(sources = emptyList()))) {
            assertEquals(MicAction.STOP, silent.microphone(connected = false, published = false, publishPending = true))
            assertEquals(MicAction.STOP, silent.microphone(connected = true, published = true, publishPending = false))
            assertEquals(MicAction.STOP, silent.microphone(connected = true, published = false, publishPending = false))
        }
    }

    @Test fun fullReconnectCannotRepublishStoppedCameraOrProjection() {
        val camera = ShareGate<Any>()
        val projection = ShareGate<Any>()
        val lens = Any()
        val display = Any()
        camera.claim(lens)
        projection.claim(display)
        var cameraMuted = false
        var displayMuted = false
        camera.published(lens) { cameraMuted = true }
        projection.published(display) { displayMuted = true }
        assertEquals(lens, camera.stop())
        assertTrue(cameraMuted)
        assertFalse(displayMuted)
        assertEquals(display, projection.stop())
        assertTrue(displayMuted)
        var lateMuted = false
        assertFalse(camera.published(lens) { lateMuted = true })
        assertTrue(lateMuted)
        assertNull(camera.track)
        assertNull(projection.track)
    }

    @Test fun projectionStoppedDuringSetupCannotClaimNewConsent() {
        val share = ShareGate<Any>()
        val stopped = Any()
        share.claim(stopped)
        assertEquals(stopped, share.stop())
        assertNull(share.stop())
        val next = Any()
        share.claim(next)
        var muted = false
        assertTrue(share.published(next) { muted = true })
        var staleMuted = false
        assertFalse(share.published(stopped) { staleMuted = true })
        assertTrue(staleMuted)
        assertFalse(muted)
        assertEquals(next, share.stop())
        assertTrue(muted)
    }
}
