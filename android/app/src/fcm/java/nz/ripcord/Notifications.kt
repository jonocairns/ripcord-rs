package nz.ripcord

import android.app.NotificationManager
import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.compose.LifecycleResumeEffect
import com.google.firebase.messaging.FirebaseMessaging
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.tasks.await
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.Permission
import uniffi.ripcord.PushPreferences
import uniffi.ripcord.PushSettings

fun RipcordApplication.startNotifications() {
    Push.app = this
    Push.scope.launch {
        session.collect { signedIn ->
            if (signedIn == null) return@collect // May still be restoring a cold-start tap.
            val registration = Registration(signedIn)
            Push.current = registration
            signedIn.scope.launch {
                combine(signedIn.status, signedIn.authRevision, signedIn.state) { status, revision, state ->
                    revision.takeIf { status == ConnectionStatus.Connected && !state.me.mustChangePassword }
                }.distinctUntilChanged().collect { if (it != null) registration.reload() }
            }
        }
    }
}

@Composable
fun NotificationEffects(session: Session?) {
    LifecycleResumeEffect(session) {
        Push.foreground = true
        Push.current?.takeIf { it.session === session }?.reload()
        onPauseOrDispose { Push.foreground = false }
    }
}

// Logout revokes the server session, leaving its choices for next time. Don't
// wait for the network to stop local delivery or clear pending navigation.
suspend fun unregisterNotifications(session: Session) = withContext(Dispatchers.Main.immediate) {
    if (Push.current?.session === session) clearNotifications()
}

fun clearNotifications() {
    Push.current = null
    Push.unregister()
}

/** Main-thread owner. The service can run before an activity or a restored session exists. */
internal object Push {
    lateinit var app: RipcordApplication
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    val local by lazy { app.getSharedPreferences("notifications", Context.MODE_PRIVATE) }
    val manager by lazy { app.getSystemService(NotificationManager::class.java)!! }
    val deviceId by lazy {
        local.getString("installation", null) ?: "fcm:${UUID.randomUUID()}".also {
            local.edit().putString("installation", it).apply()
        }
    }
    var current by mutableStateOf<Registration?>(null)
    var foreground = false
    var tap: PushAlert? = null
    private var deletion: Job? = null

    const val CHANNEL = "ripcord.alerts"
    fun permitted() = manager.areNotificationsEnabled() &&
        manager.getNotificationChannel(CHANNEL)?.importance != NotificationManager.IMPORTANCE_NONE

    fun unregister() {
        tap = null
        local.edit().remove("recipient").remove("tapKey").apply()
        manager.activeNotifications.filter { it.notification.channelId == CHANNEL }.forEach {
            manager.cancel(it.tag, it.id)
        }
        if (!local.getBoolean("requestedToken", false) || deletion?.isActive == true) return
        deletion = scope.launch {
            // Best effort while offline. Auto-init stays disabled even after opt-in.
            try {
                FirebaseMessaging.getInstance().deleteToken().await()
                local.edit().remove("requestedToken").apply()
            } catch (_: Exception) {
                // Retry on the next local reset; delivery is already gated off.
            }
        }
    }

    suspend fun token(): String? = withTimeoutOrNull(8_000) {
        deletion?.join()
        local.edit().putBoolean("requestedToken", true).apply()
        FirebaseMessaging.getInstance().token.await()
    }
}

internal class Registration(val session: Session) {
    private val recipient = session.state.value.let { "${it.me.id}@${it.server.id}" }
    private val account = "$recipient|${session.serverUrl}"
    private val pendingRemoval get() = Push.local.contains(account) && !Push.local.getBoolean(account, false)
    private var reloadPending = false
    private var renewedRevision: Long? = null
    private var lastToken: String? = null
    var settings by mutableStateOf<PushSettings?>(null)
        private set
    var working by mutableStateOf(false)
        private set
    var failure by mutableStateOf<String?>(null)
        private set
    var permitted by mutableStateOf(Push.permitted())
        private set

    fun canJoin(channel: Long) = session.client.hasChannelPermission(channel, Permission.JOIN_VOICE_CHANNELS)

    private fun connected() = Push.current === this && session.status.value == ConnectionStatus.Connected &&
        !session.state.value.me.mustChangePassword

    fun reload() {
        if (working) reloadPending = true else update(null, editing = false)
    }

    fun tokenChanged(token: String) {
        // FCM also calls onNewToken during first enablement. That request
        // already has the token; a second read could hide a failed write.
        if (settings?.preferences != null && token != lastToken) reload()
    }

    // Serialize the socket writes. A resume or token callback during an edit
    // must see its result, especially if the user just turned notifications off.
    fun update(selection: PushPreferences?, editing: Boolean = true) {
        if (working || !connected()) return
        if (editing) Push.tap = null
        if (editing && selection == null) {
            Push.local.edit().putBoolean(account, false).apply()
            settings = settings?.copy(preferences = null)
            Push.unregister()
            lastToken = null
        }
        working = true
        failure = null
        session.scope.launch {
            try {
                sync(selection)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                failure = when {
                    pendingRemoval -> "Notifications are off here. Try again to remove this device from the server."
                    settings == null -> "Couldn’t load notifications. Check that the server supports them."
                    else -> "Couldn’t update notifications. Check your connection and channel access."
                }
            } finally {
                working = false
                if (reloadPending) {
                    reloadPending = false
                    reload()
                }
            }
        }
    }

    private suspend fun sync(edit: PushPreferences?) {
        val revision = session.authRevision.value
        fun current() = connected() && revision == session.authRevision.value
        val previous = settings?.preferences
        val tap = Push.tap
        permitted = Push.permitted()
        if (!permitted && Push.local.contains("recipient")) {
            Push.unregister()
            lastToken = null
        }
        if (pendingRemoval) {
            session.client.setPushSettings(Push.deviceId, null, "")
            if (!current()) return
            Push.local.edit().remove(account).apply()
            if (settings != null) return
        }
        if (edit == null) {
            if (tap != null && Push.tap === tap) waitForDirect(tap)
            if (!current()) return
            val latest = session.client.pushSettings(Push.deviceId)
            if (!current()) return
            // A server response alone is never consent to contact Firebase.
            val local = if (Push.local.getBoolean(account, false)) latest else latest.copy(preferences = null)
            settings = local
            if (tap != null && Push.tap === tap) {
                Push.tap = null
                if (Push.permitted() && tap.allowed(session.state.value, local, ::canJoin)) {
                    session.openChannel(tap.channel)
                }
            }
        }
        val loaded = settings ?: return
        val selected = edit ?: loaded.preferences
        if (!loaded.enabled || selected == null || !permitted) {
            if (Push.local.getBoolean("requestedToken", false)) Push.unregister()
            lastToken = null
            return
        }
        val prefs = selected.copy(
            textOverrides = selected.textOverrides.filter { it.channelId in loaded.eligibleTextChannelIds },
            voiceChannelIds = selected.voiceChannelIds.filter { it in loaded.eligibleVoiceChannelIds },
        )
        val token = try {
            Push.token()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            null
        }
        if (!current() || !Push.permitted()) return
        if (token.isNullOrEmpty()) {
            failure = "Couldn’t register this device for notifications. Try again."
            return
        }
        if (edit == null && lastToken == token && renewedRevision == revision &&
            prefs == previous && prefs == selected) return
        session.client.setPushSettings(Push.deviceId, prefs, token)
        if (!current() || !Push.permitted()) return
        val saved = Push.local.edit().putBoolean(account, true).putString("recipient", recipient)
        if (!Push.local.contains("tapKey")) saved.putString("tapKey", UUID.randomUUID().toString())
        saved.apply()
        lastToken = token
        renewedRevision = revision
        settings = loaded.copy(preferences = prefs)
    }

    // A new conversation's push can arrive just ahead of direct.updated.
    suspend fun waitForDirect(alert: PushAlert) {
        if (alert.kind != PushAlert.Kind.DIRECT) return
        withTimeoutOrNull(1_000) {
            session.state.first { state ->
                !alert.matches(state) || !state.supportsDirects || state.directs.any { it.id == alert.channel }
            }
        }
    }
}
