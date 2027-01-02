package nz.ripcord

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import uniffi.ripcord.ChannelKind
import uniffi.ripcord.ClientState
import uniffi.ripcord.Message
import uniffi.ripcord.MessageEvent
import uniffi.ripcord.MessagePage

/** Pairs keep their peer key across the first send. A two-person group is still a group. */
sealed interface ChatDestination {
    val id: Long
    val isDirect get() = this !is Channel

    data class Channel(override val id: Long) : ChatDestination
    data class Peer(override val id: Long) : ChatDestination
    data class Group(override val id: Long) : ChatDestination

    fun channelId(state: ClientState): Long? = when (this) {
        is Channel -> state.channels.firstOrNull { it.id == id && it.kind == ChannelKind.TEXT }?.id
        is Group -> state.directs.firstOrNull { it.id == id && it.kind == ChannelKind.GROUP_DIRECT }?.id
        is Peer -> state.directs.firstOrNull { it.kind == ChannelKind.DIRECT && id in it.memberIds }?.id
    }

    fun available(state: ClientState): Boolean = when (this) {
        is Peer -> state.supportsDirects && id != state.me.id && state.members.any { it.id == id }
        else -> channelId(state) != null
    }
}

/** One contiguous run, newest first, matching both the wire order and the reversed lazy list. */
internal class ChatHistory {
    var messages by mutableStateOf(emptyList<Message>())
        private set
    var cursor by mutableStateOf<String?>(null)
        private set
    var loaded by mutableStateOf(false)
        private set
    var readGeneration by mutableStateOf<ULong?>(null)
        private set

    // Channel posts and reactions cascade on account deletion without per-post events.
    // A stale page or reaction response must not restore them.
    private val deleted = mutableSetOf<Long>()

    fun removeUsers(users: Set<Long>) {
        if (deleted.addAll(users)) messages = messages.mapNotNull(::retained)
    }

    private fun retained(message: Message): Message? {
        if (message.userId in deleted) return null
        if (message.reactions.none { it.userId in deleted }) return message
        return message.copy(reactions = message.reactions.filterNot { it.userId in deleted })
    }

    // A page may already be stale by the time it reaches us. Replay even edits and deletions
    // of rows that were not yet loaded when their events arrived.
    private var duringLoad: MutableList<MessageEvent>? = null

    fun clear() {
        messages = emptyList()
        cursor = null
        loaded = false
        readGeneration = null
        duringLoad = null
    }

    fun begin(older: Boolean = false) {
        if (!older) readGeneration = null
        duringLoad = mutableListOf()
    }

    fun failed() {
        duringLoad = null
    }

    fun merge(page: MessagePage, older: Boolean = false, generation: ULong? = null) {
        if (older) {
            val oldest = messages.lastOrNull()?.id
            messages = messages + page.messages.filter { oldest == null || it.id < oldest }
            cursor = page.nextCursor
        } else {
            val oldest = page.messages.lastOrNull()?.id
            val join = if (loaded && page.nextCursor != null) messages.indexOfFirst { it.id == oldest } else -1
            if (join >= 0) {
                messages = page.messages + messages.drop(join + 1)
            } else {
                // If a whole page arrived while disconnected, keeping older rows would hide a gap.
                messages = page.messages
                cursor = if (oldest != null) page.nextCursor else null
            }
            loaded = true
            readGeneration = generation
        }
        if (deleted.isNotEmpty()) messages = messages.mapNotNull(::retained)
        val events = duringLoad
        duringLoad = null
        events?.forEach(::apply)
    }

    fun apply(event: MessageEvent) {
        duringLoad?.add(event)
        when (event) {
            is MessageEvent.Created -> {
                val message = retained(event.message) ?: return
                val index = messages.binarySearch { message.id.compareTo(it.id) }
                // The send result can arrive after the live event and its preview or reactions.
                if (index >= 0 || (cursor != null && messages.isNotEmpty() && -index - 1 == messages.size)) return
                messages = messages.toMutableList().apply { add(-index - 1, message) }
            }
            is MessageEvent.Updated -> {
                val message = retained(event.message) ?: return
                val index = messages.indexOfFirst { it.id == message.id }
                if (index >= 0) messages = messages.toMutableList().apply { set(index, message) }
            }
            is MessageEvent.Deleted -> messages = messages.filterNot { it.id == event.id }
            else -> Unit
        }
    }
}
