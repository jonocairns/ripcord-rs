package nz.ripcord

import android.app.Application
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.shareIn
import kotlinx.coroutines.launch
import nz.ripcord.voice.VoiceCall
import uniffi.ripcord.ChangeListener
import uniffi.ripcord.Client
import uniffi.ripcord.ClientState
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.MessageEvent
import uniffi.ripcord.RipcordException
import uniffi.ripcord.Sound

/** Rust can call back from its worker threads before connect even returns. Never
 * block those threads or hold a reference back to the client from the listener. */
internal class SessionListener : ChangeListener {
    val changes = Channel<Unit>(Channel.CONFLATED)
    val events = Channel<MessageEvent>(Channel.BUFFERED)

    override fun changed() {
        changes.trySend(Unit)
    }

    override fun message(event: MessageEvent) {
        if (events.trySend(event).isFailure) {
            // One producer. Make space for a reload instead of losing edits silently.
            events.tryReceive()
            events.trySend(MessageEvent.Lagged)
        }
    }
}

class Session internal constructor(
    val application: Application,
    val client: Client,
    val serverUrl: String,
    listener: SessionListener,
    private val manager: SessionManager
) {
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    val chatDrafts = ChatDrafts()
    internal val foreground = MutableStateFlow(false)
    val visibleChannel = MutableStateFlow<Long?>(null)
    private val pending = MutableStateFlow<Long?>(null)
    val pendingChannel: StateFlow<Long?> = pending

    fun openChannel(channelId: Long) { pending.value = channelId }
    fun consumeChannel(channelId: Long) { pending.compareAndSet(channelId, null) }
    fun signOut() = manager.signOut(this)

    private val connection = MutableStateFlow(client.status())
    val status: StateFlow<ConnectionStatus> = connection
    private val warning = MutableStateFlow(false)
    val reconnectWarning: StateFlow<Boolean> = warning
    private val snapshot = MutableStateFlow(client.state())
    val state: StateFlow<ClientState> = snapshot
    val voice = VoiceCall(application, client, serverUrl, state, status, scope, ::playSound)
    private val epoch = MutableStateFlow(client.generation())
    val generation: StateFlow<ULong> = epoch
    private val revision = MutableStateFlow(0L)
    val authRevision: StateFlow<Long> = revision
    private var registeredGeneration = epoch.value
    private var refreshToken = client.tokens().refreshToken

    val events: SharedFlow<MessageEvent> = listener.events.receiveAsFlow().shareIn(scope, SharingStarted.Eagerly)
    private val changes = listener.changes

    internal fun observe() {
        InteractionSounds.prepare(scope)
        scope.launch {
            // Only the warning waits for the user to return. An active call keeps
            // its grace period even when the screen locks, and Rust always retries.
            combine(status, foreground, voice.channelId) { current, visible, call ->
                current to (visible || call != null)
            }.distinctUntilChanged().collectLatest { (current, audible) ->
                when (current) {
                    ConnectionStatus.Connected -> warning.value = false
                    ConnectionStatus.Reconnecting -> {
                        if (!audible || warning.value) return@collectLatest
                        delay(2_000)
                        if (client.status() == ConnectionStatus.Reconnecting) {
                            warning.value = true
                            playSound(Sound.DISCONNECT)
                        }
                    }
                    is ConnectionStatus.Stopped -> {
                        if (audible && !warning.value) playSound(Sound.DISCONNECT)
                        manager.signOut(this@Session, RipcordException.Closed(current.code, current.reason))
                    }
                }
            }
        }
        scope.launch {
            for (change in changes) {
                // Rust queues cues independently of state snapshots. The warning
                // timer above owns disconnects, so short outages stay silent.
                for (sound in client.takeSounds(voice.channelId.value)) {
                    // Background messages follow Android notification preferences.
                    if (sound == Sound.MESSAGE && !foreground.value) continue
                    if (sound != Sound.DISCONNECT) playSound(sound)
                }
                val current = client.status()
                connection.value = current
                if (current is ConnectionStatus.Stopped) return@launch
                val next = client.state()
                chatDrafts.retain(next)
                snapshot.value = next
                epoch.value = client.generation()
                val tokens = client.tokens()
                if (current == ConnectionStatus.Connected &&
                    (epoch.value != registeredGeneration || tokens.refreshToken != refreshToken)
                ) {
                    registeredGeneration = epoch.value
                    refreshToken = tokens.refreshToken
                    revision.value++
                }
                manager.save(SavedSession(serverUrl, tokens))
            }
        }
    }
}
