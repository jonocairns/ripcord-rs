package nz.ripcord.voice

import android.Manifest
import android.app.Activity
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
import android.media.AudioManager
import android.os.SystemClock.elapsedRealtime
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import nz.ripcord.voice.VoiceRules.Feed
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.ripcord.Auth
import uniffi.ripcord.ChangeListener
import uniffi.ripcord.ConnectOutcome
import uniffi.ripcord.LoginRequest
import uniffi.ripcord.LoginResponse
import uniffi.ripcord.MessageEvent
import uniffi.ripcord.Sound
import java.util.concurrent.ConcurrentLinkedQueue
import kotlin.coroutines.CoroutineContext

/** Opt in against scripts/e2e-android.sh on an otherwise idle emulator. Pipe
 * the fixture's peer.password through run-as into cache/voice-peer.password
 * before instrumentation. Never put it in runner arguments or logs. */
class VoiceCallTest {
    @Test fun callWithTone() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext.applicationContext as Application
        val credential = app.cacheDir.resolve("voice-peer.password")
        assumeTrue("Needs the loopback voice fixture", credential.isFile)
        val password = credential.readText().trim()
        credential.delete()
        for (permission in listOf(Manifest.permission.RECORD_AUDIO, Manifest.permission.POST_NOTIFICATIONS)) {
            instrumentation.uiAutomation.grantRuntimePermission(app.packageName, permission)
        }
        val launch = requireNotNull(app.packageManager.getLaunchIntentForPackage(app.packageName))
        ActivityScenario.launch<Activity>(launch).use {
            runBlocking { withContext(Dispatchers.Main) { exercise(app, password, it) } }
        }
    }

    /** Main.immediate, except that work launched while [held] waits for [release]. */
    private class Gate : CoroutineDispatcher() {
        @Volatile var held = false
        private val waiting = ConcurrentLinkedQueue<Runnable>()
        override fun isDispatchNeeded(context: CoroutineContext) = held || Dispatchers.Main.immediate.isDispatchNeeded(context)
        override fun dispatch(context: CoroutineContext, block: Runnable) {
            if (held) waiting.add(block) else Dispatchers.Main.dispatch(context, block)
        }
        fun release() {
            held = false
            while (true) (waiting.poll() ?: return).run()
        }
    }

    private suspend fun exercise(app: Application, password: String, screen: ActivityScenario<Activity>) {
        val url = "http://127.0.0.1:4991"
        val auth = Auth(url)
        val tokens = (auth.login(LoginRequest("sam", password)) as LoginResponse.Ok).v1
        val changes = Channel<Unit>(Channel.CONFLATED)
        val listener = object : ChangeListener {
            override fun changed() { changes.trySend(Unit) }
            override fun message(event: MessageEvent) = Unit
        }
        val client = (auth.connect(tokens, listener) as ConnectOutcome.Connected).client
        val gate = Gate()
        val scope = CoroutineScope(gate + SupervisorJob())
        val state = MutableStateFlow(client.state())
        val status = MutableStateFlow(client.status())
        scope.launch {
            for (change in changes) {
                state.value = client.state()
                status.value = client.status()
            }
        }
        val cues = mutableListOf<Sound>()
        val voice = VoiceCall(app, client, url, state, status, scope) { cues.add(it) }
        val audio = app.getSystemService(AudioManager::class.java)
        val notifications = app.getSystemService(NotificationManager::class.java)
        fun notice() = notifications.activeNotifications.singleOrNull { it.id == CALL_NOTIFICATION }?.notification
        fun action(label: String) = notice()?.actions?.firstOrNull { it.title.toString() == label }
        fun recording() = audio.activeRecordingConfigurations.isNotEmpty()
        suspend fun await(label: String, condition: () -> Boolean) {
            val start = elapsedRealtime()
            while (!condition()) {
                check(voice.call.value.error == null) { "$label: ${voice.call.value.error}" }
                check(elapsedRealtime() - start < 30000) { "Timed out: $label, recording=${recording()}, call=${voice.call.value}" }
                delay(50)
            }
        }
        try {
            assertFalse(recording())
            val stage = state.value.channels.single { it.name == "stage" }.id
            voice.join(stage, muted = false)
            await("listen-only seat") { voice.channelId.value == stage }
            assertFalse(voice.call.value.canSpeak)
            assertEquals(FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK, CallForeground.active?.service?.foregroundServiceType)
            voice.toggleMute()
            delay(500)
            assertFalse(recording())

            val general = state.value.channels.single { it.name == "General Voice" }.id
            voice.join(general, muted = true)
            await("muted seat with tone") { voice.channelId.value == general && voice.call.value.speaking.isNotEmpty() }
            assertEquals(FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or FOREGROUND_SERVICE_TYPE_MICROPHONE,
                CallForeground.active?.service?.foregroundServiceType)
            assertFalse(voice.call.value.publishing)
            assertFalse(recording())
            await("unmute action") { action("Unmute") != null }
            assertTrue(action("Unmute")!!.isAuthenticationRequired)
            assertTrue(notice()!!.flags and Notification.FLAG_ONGOING_EVENT != 0)
            action("Unmute")!!.actionIntent.send()
            await("first recording") { recording() && voice.call.value.publishing && action("Mute") != null }
            action("Mute")!!.actionIntent.send()
            await("recorder released") { !recording() && voice.call.value.micMuted }
            // A negotiated sender survives; a later SDK event must not reopen input.
            delay(500)
            assertTrue(voice.call.value.publishing)
            assertFalse(recording())
            voice.toggleMute()
            await("recorder restarted") { recording() }
            voice.toggleDeafen()
            await("deafened recorder released") { !recording() }
            voice.toggleMute()
            await("unmute undeafens") { recording() && !voice.call.value.deafened }
            voice.toggleMute()
            await("muted again") { !recording() }

            for (feed in listOf(Feed.SCREEN, Feed.CAMERA, Feed.SCREEN)) {
                await("$feed publication") { voice.call.value.videos.any { it.feed == feed } }
                voice.watch(voice.call.value.videos.single { it.feed == feed })
                await("$feed decoding") { voice.call.value.watchedVideo.frames >= 3 }
                assertTrue(voice.call.value.watchedVideo.width > 0)
                assertFalse(recording())
                voice.stopWatching()
                assertEquals(null, voice.watchedTrack.value)
            }
            voice.leave()
            await("seat and notification gone") {
                notice() == null && cues.lastOrNull() == Sound.LEAVE && state.value.voice.none { it.userId == state.value.me.id }
            }
            assertFalse(recording())

            // A join with the mic on that is still pending when the app leaves
            // the screen must connect muted, and stay muted on return.
            fun text() = notice()?.extras?.getCharSequence(Notification.EXTRA_TEXT)?.toString()
            gate.held = true
            voice.join(general, muted = false)
            await("pending notice") { text() == "Joining · Mic on" }
            withContext(Dispatchers.IO) { screen.moveToState(Lifecycle.State.CREATED) }
            await("latched notice") { text() == "Joining · Muted" }
            gate.release()
            await("muted in the background") { voice.channelId.value == general && action("Unmute") != null }
            assertEquals("Muted", text())
            delay(1000)
            withContext(Dispatchers.IO) { screen.moveToState(Lifecycle.State.RESUMED) }
            delay(500)
            assertTrue(voice.call.value.micMuted)
            assertFalse(voice.call.value.publishing)
            assertFalse(recording())
            voice.leave()
            await("second seat gone") { notice() == null && state.value.voice.none { it.userId == state.value.me.id } }
        } finally {
            voice.leaveForSignOut()
            scope.cancel()
            client.disconnect()
            auth.logout(tokens.refreshToken)
        }
    }
}
