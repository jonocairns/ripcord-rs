package nz.ripcord

import android.content.Context
import android.net.Uri
import android.os.SystemClock
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.ErrorCode
import uniffi.ripcord.MessageEvent
import uniffi.ripcord.MessagePage
import uniffi.ripcord.Permission
import uniffi.ripcord.RipcordException

private const val UNAVAILABLE = "This conversation is unavailable."

internal class ChatModel(
    private val session: Session,
    val destination: ChatDestination,
    val channelId: Long?,
    private val screen: CoroutineScope,
) {
    val draft = session.chatDrafts[destination]
    val history = ChatHistory()
    private val client = session.client
    private var page: Job? = null
    private var lastTyped: Long? = null
    private val typing = mutableStateMapOf<Long, Job>()
    var loading by mutableStateOf(false)
        private set
    var loadError by mutableStateOf<String?>(null)
        private set
    var loadingOlder by mutableStateOf(false)
        private set
    val unavailable get() = loadError == UNAVAILABLE
    var sentId by mutableStateOf<Long?>(null)
        private set

    // The other person's private block or permission settings must not be disclosed.
    private fun failure(error: RipcordException) =
        if (destination.isDirect && error is RipcordException.Api && error.code == ErrorCode.FORBIDDEN) {
            UNAVAILABLE
        } else errorMessage(error)

    suspend fun observe(): Unit = coroutineScope {
        client.openedChat(channelId)
        if (channelId == null) {
            history.merge(MessagePage(emptyList(), null))
            return@coroutineScope
        }
        if (!destination.isDirect) launch(start = CoroutineStart.UNDISPATCHED) {
            var previous = emptySet<Long>()
            session.state.map { it.members }.distinctUntilChanged().collect { members ->
                val current = members.mapTo(mutableSetOf()) { it.id }
                history.removeUsers(previous - current)
                previous = current
            }
        }
        // Subscribe before the first request so events racing the snapshot are replayed.
        launch(start = CoroutineStart.UNDISPATCHED) {
            session.events.collect { event ->
                when (event) {
                    is MessageEvent.Created -> if (event.message.channelId == channelId) {
                        typing.remove(event.message.userId)?.cancel()
                        history.apply(event)
                    }
                    is MessageEvent.Updated -> if (event.message.channelId == channelId) history.apply(event)
                    is MessageEvent.Deleted -> if (event.channelId == channelId) history.apply(event)
                    is MessageEvent.HistoryInvalidated -> if (event.channelId == channelId) load(reset = true)
                    MessageEvent.Lagged -> load()
                    is MessageEvent.Typing -> if (event.channelId == channelId && event.userId != session.state.value.me.id) {
                        typing.remove(event.userId)?.cancel()
                        typing[event.userId] = launch {
                            delay(8_000)
                            typing.remove(event.userId)
                        }
                    }
                }
            }
        }
        try {
            // A reconnect can replace the snapshot without a visible change of status.
            session.generation.collect { load() }
        } finally {
            page?.cancel()
        }
    }

    fun load(older: Boolean = false, reset: Boolean = false) {
        if (channelId == null || (older && (loading || history.cursor == null))) return
        val before = if (older) history.cursor else null
        page?.cancel()
        loading = true
        loadingOlder = older
        loadError = null
        if (reset || (!older && destination is ChatDestination.Group)) history.clear()
        val generation = session.generation.value
        history.begin(older)
        page = screen.launch {
            try {
                val result = client.listMessages(channelId, before, 50u)
                ensureActive()
                history.merge(result, older, generation)
            } catch (error: RipcordException) {
                ensureActive()
                history.failed()
                loadError = failure(error)
                if (unavailable) history.clear()
            }
            loading = false
        }
    }

    fun typingLine(names: Map<Long, String>): String? {
        val people = typing.keys.mapNotNull(names::get).sorted()
        return when (people.size) {
            0 -> null
            1 -> "${people[0]} is typing…"
            2 -> "${people[0]} and ${people[1]} are typing…"
            else -> "Several people are typing…"
        }
    }

    fun typed() {
        if (channelId == null || draft.editing != null || session.status.value != ConnectionStatus.Connected) return
        val now = SystemClock.elapsedRealtime()
        if (lastTyped?.let { now - it < 3_000 } == true) return
        lastTyped = now
        screen.launch {
            try {
                client.signalTyping(channelId)
            } catch (_: RipcordException) {
                // Typing is transient. A later keystroke signals again.
            }
        }
    }

    suspend fun markRead(through: Long?) {
        if (channelId == null || history.readGeneration != client.generation()) return
        try {
            if (destination.isDirect) client.markDirectRead(channelId, through ?: return)
            else client.markRead(channelId)
        } catch (_: RipcordException) {
            // Read markers catch up on the next visible message or reconnect.
        }
    }

    fun attach(context: Context, uri: Uri) {
        if (destination.isDirect || channelId == null || !client.hasChannelPermission(channelId, Permission.UPLOAD_FILES)) return
        draft.uploading++
        session.scope.launch {
            try {
                val (bytes, preview) = prepareChatPhoto(context, uri)
                val file = withContext(Dispatchers.IO) { client.upload("photo.jpg", bytes) }
                draft.add(PendingPhoto(file, preview, SystemClock.elapsedRealtime()))
            } catch (error: CancellationException) {
                throw error
            } catch (error: RipcordException) {
                draft.error = failure(error)
            } catch (_: Exception) {
                draft.error = "Couldn’t read the photo."
            } finally {
                draft.uploading--
            }
        }
    }

    fun removePhoto(id: String) {
        draft.remove(listOf(id))
        session.scope.launch {
            try {
                client.deleteTempFile(id)
            } catch (_: RipcordException) {
                // The server also expires abandoned uploads.
            }
        }
    }

    fun submit() {
        if (session.status.value != ConnectionStatus.Connected) return
        val request = draft.begin(SystemClock.elapsedRealtime()) ?: return
        val content = request.text.trim()
        // An ambiguous failure never resends automatically. An in-flight send, unlike a page
        // load, belongs to the session and can finish after the user navigates away.
        session.scope.launch {
            try {
                if (request.edit != null) {
                    history.apply(MessageEvent.Updated(client.editMessage(request.edit, content)))
                } else {
                    val message = if (channelId != null) client.sendMessage(channelId, content, request.files)
                    else client.sendDirect(destination.id, content)
                    history.apply(MessageEvent.Created(message))
                    sentId = message.id
                }
                draft.sent(request)
            } catch (error: RipcordException) {
                if (request.files.isNotEmpty() && error is RipcordException.Api && error.code == ErrorCode.NOT_FOUND) {
                    draft.remove(request.files)
                    draft.failed(request, ChatDraft.EXPIRED, retryable = false)
                } else {
                    val reason = failure(error)
                    draft.failed(request, reason, retryable = reason != UNAVAILABLE)
                }
            }
        }
    }

    private fun change(action: suspend () -> Unit) {
        session.scope.launch {
            try {
                action()
            } catch (error: RipcordException) {
                draft.error = failure(error)
            }
        }
    }

    fun delete(id: Long) = change {
        if (channelId != null) {
            client.deleteMessage(id)
            history.apply(MessageEvent.Deleted(id, channelId))
        }
    }

    fun removePreview(id: Long) = change { client.removePreview(id) }

    fun react(id: Long, emoji: String, removeOnly: Boolean) = change {
        val updated = if (removeOnly) client.removeReaction(id, emoji) else client.toggleReaction(id, emoji)
        history.apply(MessageEvent.Updated(updated))
    }

    fun unblock() = change { client.setDirectBlock(destination.id, false) }
}
