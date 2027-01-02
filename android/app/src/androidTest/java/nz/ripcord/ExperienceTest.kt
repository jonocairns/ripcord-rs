package nz.ripcord

import android.content.Context
import android.graphics.Bitmap
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import java.nio.ByteBuffer
import java.util.UUID
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec
import kotlinx.coroutines.runBlocking
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import uniffi.ripcord.*

/** Run with -e experience true on the signed-out emulator from scripts/e2e-android.sh. */
class ExperienceTest {
    @get:Rule val ui = createAndroidComposeRule<MainActivity>()
    private val base = "http://127.0.0.1:4991"
    private val suffix = UUID.randomUUID().toString().take(8)
    private val args = InstrumentationRegistry.getArguments()

    private fun find(matcher: SemanticsMatcher): SemanticsNodeInteraction {
        ui.waitUntil(10_000) { ui.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty() }
        return ui.onAllNodes(matcher).onFirst()
    }

    private fun text(label: String) = find(hasText(label))
    private fun icon(label: String) = find(hasContentDescription(label))
    private fun field(label: String) = find(hasTestTag(label))

    private fun capture(name: String) {
        if (args.getString("screenshots") != "true") return
        ui.waitForIdle()
        // Keyboard and window transitions run outside the Compose test clock.
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.waitForIdle(350, 5_000)
        val image = automation.takeScreenshot()
        ui.activity.cacheDir.resolve("experience-$name.png").outputStream().use {
            image.compress(Bitmap.CompressFormat.PNG, 100, it)
        }
        image.recycle()
    }

    @Test fun signedIn() {
        assumeTrue(args.getString("experience") == "true")
        val manager = (ui.activity.application as RipcordApplication).manager
        ui.waitUntil(10_000) { !manager.connecting }
        check(manager.session.value == null && manager.offline == null) { "Use a signed-out test emulator" }
        val password = UUID.randomUUID().toString()
        val names = listOf("Ash-$suffix", "Bea-$suffix")
        runBlocking {
            Auth(base).use { auth ->
                names.forEach { name ->
                    val registered = auth.login(LoginRequest(name.lowercase(), UUID.randomUUID().toString(),
                        mode = LoginMode.REGISTER, displayName = name)) as LoginResponse.Ok
                    auth.logout(registered.v1.refreshToken)
                }
            }
        }
        ui.runOnIdle {
            manager.form.apply {
                changeServer(base)
                identity = "kit-$suffix"
                this.password = password
                registering = true
                editedName = "Kit"
            }
            manager.submit()
        }
        ui.waitUntil(15_000) { manager.session.value != null || manager.form.error != null }
        val session = checkNotNull(manager.session.value) { manager.form.error.orEmpty() }
        try {
            conversations(session, names)
            account(session, password)
        } finally {
            ui.runOnIdle { session.signOut() }
            ui.waitUntil(10_000) { manager.session.value == null && !manager.connecting }
        }
    }

    private fun conversations(session: Session, names: List<String>) {
        val first = session.state.value.members.single { it.name == names.first() }.id
        text("General Text").assertIsDisplayed()
        capture("channels")
        val history = session.state.value.channels.single { it.name == "history" }
        ui.runOnIdle { session.openChannel(history.id) }
        find(hasText("History message 120", substring = true))
        find(hasScrollToIndexAction()).performScrollToIndex(49)
        val older = find(hasText("History message 70", substring = true))
        older.assertIsDisplayed()
        icon("Members").performClick()
        text("Find a member").assertIsDisplayed()
        check(session.visibleChannel.value == null)
        ui.onNodeWithText("Jump to latest").assertDoesNotExist()
        icon("Back").performClick()
        older.assertIsDisplayed()
        icon("Back").performClick()
        find(hasText(" members", substring = true)).performClick()
        text("Find a member").performTextReplacement(suffix)
        text(names.first()).performClick()
        icon("Block ${names.first()}").performClick()
        text("Block member").performClick()
        ui.waitUntil(5_000) { first in session.state.value.blockedUserIds }
        text("Blocked").performClick()
        icon("Unblock ${names.first()}").performClick()
        ui.waitUntil(5_000) { first !in session.state.value.blockedUserIds }
        icon("Message ${names.first()}").performClick()
        find(hasText("Send a message to start", substring = true))
        icon("Back").performClick()
        icon("New message").performClick()
        for (name in names) {
            text("Find a member").performTextReplacement(suffix)
            text(name).performClick()
        }
        text("Group name (optional)").performTextReplacement("Friday games")
        capture("picker")
        text("Start new group").performClick()
        find(hasText("Friday games") and !hasSetTextAction()).performClick()
        text("Conversation details").assertIsDisplayed()
        val group = session.state.value.directs.single()
        val expected = session.state.value.members.filter { it.name in names }.map { it.id } + session.state.value.me.id
        check(group.kind == ChannelKind.GROUP_DIRECT && group.memberIds.toSet() == expected.toSet())
        text("Rename group").performClick()
        text("Group name").performTextReplacement("Saturday games")
        text("Save").performClick()
        text("Leave group")
        text("Saturday games").assertIsDisplayed()
        capture("details")
        icon("Back").performClick()
        icon("Back").performClick()
        text("Saturday games").assertIsDisplayed()
        capture("messages")
        text("Saturday games").performClick()
        icon("Back")
        text("Saturday games").performClick()
        text("Leave group").performClick()
        text("Leave").performClick()
        text("No conversations yet.").assertIsDisplayed()
        check(session.state.value.directs.isEmpty())
    }

    private fun account(session: Session, password: String) {
        text("Settings").performClick()
        val prefs = ui.activity.getSharedPreferences("ripcord", Context.MODE_PRIVATE)
        val sound = prefs.getBoolean("soundEffects", true)
        text("Sound effects").performScrollTo().performClick()
        check(prefs.getBoolean("soundEffects", true) != sound)
        text("Sound effects").performClick()
        capture("settings")
        text("Change password").performScrollTo().performClick()
        val next = UUID.randomUUID().toString()
        field("Current password").performTextInput(password)
        field("New password (8–128 characters)").performTextInput(next)
        field("Confirm new password").performTextInput(next)
        val generation = session.generation.value
        find(hasText("Change password") and hasClickAction()).performScrollTo().performClick()
        // The fixture closes the socket after acknowledging a successful password change.
        ui.waitUntil(10_000) { session.generation.value != generation }
        text("Two-factor sign-in").performScrollTo().performClick()
        field("Current password").performTextInput(next)
        text("Continue").performScrollTo().performClick()
        val key = field("authenticatorKey").fetchSemanticsNode().config[SemanticsProperties.Text].single().text
        field("Authenticator code").performScrollTo().performTextInput(authenticatorCode(key))
        text("Turn on two-factor sign-in").performScrollTo().performClick()
        val codes = field("recoveryCodes").fetchSemanticsNode().config[SemanticsProperties.Text].single().text
        check(codes.lines().size == 8)
        val channel = session.state.value.channels.single { it.name == "General Text" }
        ui.runOnIdle { session.openChannel(channel.id) }
        ui.waitForIdle()
        check(session.pendingChannel.value == channel.id)
        text("I saved my codes").performScrollTo().performClick()
        icon("Members").assertIsDisplayed()
        check(session.state.value.me.totpEnabled && session.pendingChannel.value == null)
    }

    // Same standard 30-second authenticator as the iOS session flow test.
    private fun authenticatorCode(key: String): String {
        val secret = key.chunked(8).flatMap { block ->
            val value = block.fold(0L) { bits, c -> (bits shl 5) or "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(c).toLong() }
            (4 downTo 0).map { (value shr (8 * it)).toByte() }
        }.toByteArray()
        val mac = Mac.getInstance("HmacSHA1")
        mac.init(SecretKeySpec(secret, mac.algorithm))
        val hash = mac.doFinal(ByteBuffer.allocate(8).putLong(System.currentTimeMillis() / 30_000).array())
        val value = ByteBuffer.wrap(hash).getInt(hash.last().toInt() and 15) and Int.MAX_VALUE
        return (value % 1_000_000).toString().padStart(6, '0')
    }
}
