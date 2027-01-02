package nz.ripcord

import android.app.Activity
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.view.View
import android.view.ViewGroup
import android.view.inspector.WindowInspector
import androidx.activity.ComponentActivity
import androidx.activity.enableEdgeToEdge
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.core.app.ActivityOptionsCompat
import androidx.media3.common.Player
import androidx.media3.ui.PlayerView
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import uniffi.ripcord.*
import java.util.UUID

/** Opt in with -e messaging true on a signed-out emulator running scripts/e2e-android.sh.
 * The picker returns a test URI so the test never reads the user's photo library. */
class MessagingTest {
    @get:Rule val ui = createAndroidComposeRule<ComponentActivity>()
    private val base = "http://127.0.0.1:4991"
    private val args = InstrumentationRegistry.getArguments()

    private fun find(matcher: SemanticsMatcher): SemanticsNodeInteraction {
        ui.waitUntil(10_000) { ui.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty() }
        return ui.onAllNodes(matcher).onFirst()
    }

    private fun text(value: String) = find(hasText(value, substring = true))
    private fun icon(value: String) = find(hasContentDescription(value))

    private fun capture(name: String) {
        if (args.getString("screenshots") != "true") return
        ui.waitForIdle()
        // Wait for system keyboard and window animations, outside Compose's clock.
        InstrumentationRegistry.getInstrumentation().uiAutomation.waitForIdle(350, 5_000)
        val image = InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot()
        ui.activity.cacheDir.resolve("chat-$name.png").outputStream().use {
            image.compress(Bitmap.CompressFormat.PNG, 100, it)
        }
        image.recycle()
    }

    @Test fun conversation() {
        assumeTrue(args.getString("messaging") == "true")
        val app = ui.activity.application
        check(SessionStore(app).load() == null) { "Use a signed-out test emulator" }
        val manager = SessionManager(app)
        val id = UUID.randomUUID().toString().take(10)
        ui.runOnIdle { manager.resume() }
        ui.waitUntil(10_000) { !manager.connecting }
        ui.runOnIdle {
            manager.form.apply {
                changeServer(base)
                identity = "casey-$id"
                password = UUID.randomUUID().toString()
                registering = true
                editedName = "Casey"
            }
            manager.submit()
        }
        ui.waitUntil(15_000) { manager.session.value != null || manager.form.error != null }
        val session = checkNotNull(manager.session.value) { manager.form.error.orEmpty() }
        try {
            runBlocking {
                Auth(base).use { auth ->
                    val login = auth.login(LoginRequest("riley-$id", UUID.randomUUID().toString(),
                        mode = LoginMode.REGISTER, displayName = "Riley")) as LoginResponse.Ok
                    val peer = (auth.connect(login.v1, SessionListener()) as ConnectOutcome.Connected).client
                    try {
                        exercise(session, peer)
                    } finally {
                        peer.disconnect()
                        auth.logout(peer.tokens().refreshToken)
                    }
                }
            }
        } finally {
            ui.runOnIdle { session.signOut() }
            ui.waitUntil(10_000) { manager.session.value == null && !manager.connecting }
        }
    }

    private suspend fun exercise(session: Session, peer: Client) {
        val me = session.state.value.me.id
        val pair = ChatDestination.Peer(peer.state().me.id)
        fun channel(name: String) = ChatDestination.Channel(session.state.value.channels.single { it.name == name }.id)
        var destination by mutableStateOf<ChatDestination>(channel("history"))
        var covered by mutableStateOf(false)
        val photo = ui.activity.cacheDir.resolve("$me-test.png")
        val picker = object : ActivityResultRegistryOwner {
            override val activityResultRegistry = object : ActivityResultRegistry() {
                override fun <I, O> onLaunch(requestCode: Int, contract: ActivityResultContract<I, O>, input: I,
                    options: ActivityOptionsCompat?) {
                    dispatchResult(requestCode, Activity.RESULT_OK, Intent().setData(Uri.fromFile(photo)))
                }
            }
        }
        ui.runOnIdle { ui.activity.enableEdgeToEdge() }
        ui.setContent {
            val state by session.state.collectAsState()
            RipcordTheme {
                CompositionLocalProvider(LocalActivityResultRegistryOwner provides picker) {
                    ChatScreen(session, state, destination, {}, {}, {}, Modifier.safeDrawingPadding(), covered)
                }
            }
        }
        text("History message 120")
        val history = find(hasScrollToIndexAction())
        history.performScrollToIndex(49)
        text("History message 70")
        history.performScrollToIndex(99)
        text("History message 20")
        history.performScrollToIndex(120)
        ui.onNodeWithText("History message 1").assertIsDisplayed()
        capture("history")
        text("Jump to latest").performClick()
        text("History message 120").assertIsDisplayed()

        destination = channel("announcements")
        text("Welcome to #announcements")
        text("permission to send")
        ui.onNode(hasSetTextAction()).assertDoesNotExist()
        capture("readonly")

        destination = pair
        text("Send a message to start")
        find(hasSetTextAction()).performTextInput("I’ll bring the controller.")
        covered = true
        val first = peer.sendDirect(me, "Are we still on for **Friday**?")
        text("Are we still on")
        fun unread() = session.state.value.readStates.firstOrNull { it.channelId == first.channelId }?.unreadCount
        delay(600)
        check(unread() == 1L)
        covered = false
        ui.waitUntil(5_000) { unread() == 0L }
        peer.signalTyping(first.channelId)
        text("is typing")
        capture("draft")
        icon("Send message").performClick()
        ui.waitUntil(5_000) { session.chatDrafts[pair].input.text.isEmpty() }
        val sent = peer.listMessages(first.channelId, null, 1u).messages.single()
        check(sent.content == "I’ll bring the controller.")
        text("bring the controller").performTouchInput { longClick() }
        text("Edit").performClick()
        find(hasSetTextAction()).performTextReplacement("I’ll bring two controllers.")
        capture("edit")
        icon("Save edit").performClick()
        text("(edited)")
        text("two controllers").performTouchInput { longClick() }
        text("Add Reaction").performClick()
        icon("🔥").performClick()
        icon("🔥, 1")
        peer.sendMessage(first.channelId, "<@$me> meet at `7:30` by the **lobby**. 🎮", emptyList())
        text("lobby")
        capture("direct")
        text("two controllers").performTouchInput { longClick() }
        text("Delete").performClick()
        text("Delete this message?")
        ui.onNodeWithText("Delete").performClick()
        ui.waitUntil(5_000) { ui.onAllNodesWithText("two controllers", substring = true).fetchSemanticsNodes().isEmpty() }
        check(peer.listMessages(first.channelId, null, 10u).messages.none { it.id == sent.id })

        destination = channel("gallery")
        icon("ripcord-logo.png")
        capture("gallery")
        icon("ripcord-logo.png").performClick()
        ui.waitUntil(10_000) { ui.onAllNodesWithContentDescription("ripcord-logo.png").fetchSemanticsNodes().size == 2 }
        capture("image")
        icon("Close").performClick()
        text("release-notes.txt").performClick()
        text("Ripcord release notes")
        capture("file")
        icon("Close").performClick()
        text("recording.wav").performClick()
        icon("Close")
        val audio = ui.runOnIdle { checkNotNull(player(WindowInspector.getGlobalWindowViews().last())) }
        ui.waitUntil(15_000) { ui.runOnUiThread { audio.currentPosition > 0 && audio.isPlaying } }
        ui.runOnIdle { audio.pause(); audio.seekTo(45_000) }
        ui.waitUntil(10_000) { ui.runOnUiThread { audio.playbackState == Player.STATE_READY && audio.currentPosition == 45_000L } }
        capture("player")
        icon("Close").performClick()

        val general = channel("General Text")
        destination = general
        icon("Attach a photo")
        // Simulate the session seeing a revoke and regrant between two UI snapshots.
        find(hasSetTextAction()).performTextInput("discard me")
        ui.runOnIdle {
            val state = session.state.value
            session.chatDrafts.retain(state.copy(channels = state.channels.filterNot { it.id == general.id }))
            session.chatDrafts.retain(state)
        }
        ui.onNodeWithText("discard me").assertDoesNotExist()
        val bitmap = Bitmap.createBitmap(480, 300, Bitmap.Config.ARGB_8888)
        bitmap.eraseColor(android.graphics.Color.GREEN)
        try {
            photo.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
            session.client.expireAccessTokenForTesting()
            icon("Attach a photo").performClick()
            icon("Attached photo.jpg")
            capture("upload")
            icon("Send message").performClick()
            ui.waitUntil(10_000) { session.chatDrafts[general].photos.isEmpty() }
            val uploaded = peer.listMessages(general.id, null, 10u).messages.first { it.userId == me }
            try {
                val file = uploaded.files.single()
                check(file.originalName == "photo.jpg")
                check(peer.readAttachmentRange(file, 0, 2u).contentEquals(byteArrayOf(-1, -40)))
                icon("photo.jpg").performClick()
                icon("Close")
                // The viewer outlives the lazy row, but not the actual post.
                val tall = peer.sendMessage(general.id, "Incoming message\n".repeat(90), emptyList())
                try {
                    text("Incoming message")
                    ui.waitUntil(5_000) { ui.onAllNodesWithContentDescription("photo.jpg").fetchSemanticsNodes().size == 1 }
                    ui.onNodeWithContentDescription("Close").assertIsDisplayed()
                } finally {
                    peer.deleteMessage(tall.id)
                }
            } finally {
                session.client.deleteMessage(uploaded.id)
            }
            ui.waitUntil(5_000) { ui.onAllNodesWithContentDescription("Close").fetchSemanticsNodes().isEmpty() }
        } finally {
            photo.delete()
        }
    }

    private fun player(view: View): Player? {
        if (view is PlayerView) return view.player
        if (view is ViewGroup) for (index in 0 until view.childCount) player(view.getChildAt(index))?.let { return it }
        return null
    }
}
