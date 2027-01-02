package nz.ripcord

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.ArrowDownward
import androidx.compose.material.icons.filled.ChatBubbleOutline
import androidx.compose.material.icons.filled.Group
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Sync
import androidx.compose.material.icons.filled.Tag
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.compose.currentStateAsState
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.ripcord.ClientState
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.FileRef
import uniffi.ripcord.Permission

@Composable
fun ChatScreen(
    session: Session,
    state: ClientState,
    destination: ChatDestination,
    onBack: () -> Unit,
    onMembers: () -> Unit,
    onInbox: () -> Unit,
    modifier: Modifier = Modifier,
    covered: Boolean = false,
) {
    if (!destination.available(state)) return
    // A revoke and regrant while stopped can leave the same channel ID but a new draft.
    key(session, destination, session.chatDrafts[destination]) {
        val id = destination.channelId(state)
        val scope = rememberCoroutineScope()
        val chat = remember(id) { ChatModel(session, destination, id, scope) }
        LaunchedEffect(chat) { chat.observe() }
        val status by session.status.collectAsStateWithLifecycle()
        val warning by session.reconnectWarning.collectAsStateWithLifecycle()
        val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
        var rowCovered by remember { mutableStateOf(false) }
        var viewer by remember(chat, covered) { mutableStateOf<FileRef?>(null) }
        val error = chat.draft.error
        val visible = !covered && !rowCovered && viewer == null && error == null && lifecycle == Lifecycle.State.RESUMED &&
            LocalWindowInfo.current.isWindowFocused
        DisposableEffect(visible, id) {
            if (visible) session.visibleChannel.value = id
            onDispose { if (visible) session.visibleChannel.compareAndSet(id, null) }
        }

        val directory = remember(state.members) { MemberDirectory(state.members) }
        val peer = if (destination is ChatDestination.Peer) directory.byId[destination.id] else null
        val group = if (destination is ChatDestination.Group) state.directs.first { it.id == id } else null
        val channel = if (!destination.isDirect) state.channels.first { it.id == id } else null
        val title = peer?.name ?: group?.title(state.me.id, directory) ?: "#${channel?.name}"
        val members = group?.memberIds ?: listOfNotNull(peer?.id)
        val topic = when {
            group != null -> if (members.size == 1) "1 member" else "${members.size} members"
            peer != null -> peer.directStatus(state)
            else -> channel?.topic
        }
        val canSend = remember(state, id) {
            if (id != null) session.client.hasChannelPermission(id, Permission.SEND_MESSAGES)
            else peer != null && session.client.canSendDirect(peer.id)
        }
        val connected = status == ConnectionStatus.Connected
        val otherUnread = state.readStates.filter { it.channelId < 0 && it.channelId != id }.sumOf { it.unreadCount }

        Column(modifier.fillMaxSize().background(Dusk.chat)) {
            ChatHeader(title, topic, destination.isDirect, otherUnread, onBack, onMembers, onInbox) {
                DirectAvatar(session, directory, members, state.me.id, group != null, size = 36.dp)
            }
            ChatTimeline(session, state, chat, directory, title, topic, canSend, visible && connected,
                onCovered = if (covered) null else { value -> rowCovered = value },
                onOpen = { viewer = it }, modifier = Modifier.weight(1f))
            if (warning) {
                Row(Modifier.fillMaxWidth().background(Dusk.dangerSurface).padding(12.dp, 8.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.Center) {
                    Icon(Icons.Default.Sync, null, Modifier.size(18.dp), tint = Dusk.danger)
                    Text("Reconnecting…", Modifier.padding(start = 8.dp), color = Dusk.danger,
                        style = MaterialTheme.typography.labelLarge)
                }
            }
            chat.typingLine(if (destination.isDirect) directory.directNames else directory.profileNames)?.let {
                Text(it, Modifier.padding(start = 16.dp, top = 4.dp, end = 16.dp), maxLines = 1,
                    overflow = TextOverflow.Ellipsis, color = Dusk.secondary, style = MaterialTheme.typography.bodySmall)
            }
            if (canSend) {
                val upload = remember(state, id) {
                    !destination.isDirect && id != null && session.client.hasChannelPermission(id, Permission.UPLOAD_FILES)
                }
                ChatComposer(chat, title, members.filter { it != state.me.id }.mapNotNull(directory.byId::get),
                    connected, upload, covered)
            } else {
                val blocked = peer != null && peer.id in state.blockedUserIds
                val reason = when {
                    channel != null -> "You don’t have permission to send messages in this channel."
                    group != null && members.size == 1 -> "Everyone else has left this group."
                    blocked -> "You blocked $title."
                    peer?.banned == true -> "$title is banned from this server."
                    else -> "You don’t have permission to send messages on this server."
                }
                Row(Modifier.fillMaxWidth().padding(16.dp, 12.dp), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Icon(Icons.Default.Lock, null, Modifier.size(18.dp), tint = Dusk.secondary)
                    Text(reason, Modifier.weight(1f), color = Dusk.secondary, style = MaterialTheme.typography.bodyMedium)
                    if (blocked) TextButton(onClick = chat::unblock, enabled = connected) { Text("Unblock") }
                }
            }
        }
        viewer?.let { file ->
            if (chat.history.messages.any { file in it.files }) {
                AttachmentViewer(session.client, file, close = { viewer = null }, onError = { chat.draft.error = it })
            } else {
                // The post was deleted or the server rotated the file reference.
                SideEffect { viewer = null }
            }
        }
        if (!covered && error != null) {
            AlertDialog(onDismissRequest = { chat.draft.error = null }, title = { Text("Something went wrong") },
                text = { Text(error) }, confirmButton = {
                    TextButton(onClick = { chat.draft.error = null }) { Text("OK") }
                })
        }
    }
}

@Composable
private fun ChatHeader(
    title: String, topic: String?, direct: Boolean, unread: Long,
    onBack: () -> Unit, onMembers: () -> Unit, onInbox: () -> Unit,
    avatar: @Composable () -> Unit,
) {
    Row(Modifier.fillMaxWidth().background(Dusk.navigation).heightIn(min = 60.dp).padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically) {
        IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back", tint = Dusk.heading) }
        val details = if (direct) Modifier.clickable(role = Role.Button, onClickLabel = "Conversation details", onClick = onMembers)
            else Modifier
        Row(Modifier.weight(1f).then(details).heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            if (direct) avatar() else Icon(Icons.Default.Tag, null, tint = Dusk.accent)
            Column(Modifier.weight(1f, fill = false)) {
                Text(if (direct) title else title.removePrefix("#"), color = Dusk.heading,
                    style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (direct && topic != null) Text(topic, style = MaterialTheme.typography.bodySmall, color = Dusk.secondary,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (direct) Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = Dusk.secondary)
        }
        if (unread > 0) IconButton(onClick = onInbox) {
            BadgedBox(badge = { Badge(containerColor = Dusk.accent) }) {
                Icon(Icons.Default.ChatBubbleOutline, "Direct messages, $unread unread", tint = Dusk.heading)
            }
        }
        if (!direct) IconButton(onClick = onMembers) { Icon(Icons.Default.Group, "Members", tint = Dusk.heading) }
    }
}

@Composable
private fun ChatTimeline(
    session: Session, state: ClientState, chat: ChatModel, directory: MemberDirectory,
    title: String, topic: String?, canSend: Boolean, visible: Boolean,
    onCovered: ((Boolean) -> Unit)?, onOpen: (FileRef) -> Unit, modifier: Modifier,
) {
    val list = rememberLazyListState()
    val scope = rememberCoroutineScope()
    val history = chat.history
    val messages = history.messages
    val id = chat.channelId
    val destination = chat.destination
    val react = remember(state, id) { id != null && session.client.hasChannelPermission(id, Permission.REACT_TO_MESSAGES) }
    val manage = remember(state, id) { id != null && session.client.hasChannelPermission(id, Permission.MANAGE_MESSAGES) }
    val retract = remember(state, id) { id != null && session.client.canRetractPairReaction(id) }
    // Capture the position before a new row moves the current anchor. Instant scrolls
    // (including accessibility actions) don't always emit an in-progress frame.
    val following = !list.canScrollBackward
    LaunchedEffect(messages.firstOrNull()?.id, chat.sentId) {
        if (messages.isNotEmpty() && (following || chat.sentId == messages.first().id)) list.scrollToItem(0)
    }
    LaunchedEffect(chat) {
        snapshotFlow {
            // Wait for layout to catch up with a new page before using the old start marker.
            history.cursor?.takeIf {
                !chat.loading && chat.loadError == null && list.layoutInfo.totalItemsCount == history.messages.size + 1 &&
                    list.layoutInfo.visibleItemsInfo.any { it.key == "start" }
            }
        }.collect { if (it != null) chat.load(older = true) }
    }

    val generation by session.generation.collectAsStateWithLifecycle()
    if (visible && history.readGeneration == generation && id != null) {
        val read = state.readStates.firstOrNull { it.channelId == id }
        if (destination.isDirect && read != null && read.unreadCount > 0) {
            // Reverse layout measures offsets from the bottom. A tall row counts when its
            // final line enters the viewport, even if its top is offscreen.
            val through by remember(list) {
                derivedStateOf {
                    val layout = list.layoutInfo
                    layout.visibleItemsInfo.firstNotNullOfOrNull { item ->
                        if (item.offset in layout.viewportStartOffset until layout.viewportEndOffset) item.key as? Long else null
                    }
                }
            }
            LaunchedEffect(chat, generation, through, read.lastReadMessageId) {
                val seen = through ?: return@LaunchedEffect
                if (seen > (read.lastReadMessageId ?: Long.MIN_VALUE)) {
                    delay(250)
                    if (through == seen) chat.markRead(seen)
                }
            }
        } else if (!destination.isDirect) {
            LaunchedEffect(chat, generation, read?.unreadCount) {
                if ((read?.unreadCount ?: 0) > 0) {
                    delay(500)
                    chat.markRead(null)
                }
            }
        }
    }

    Column(modifier.fillMaxWidth()) {
        LazyColumn(Modifier.weight(1f).fillMaxWidth(), state = list, reverseLayout = true, contentPadding = PaddingValues(vertical = 12.dp)) {
            itemsIndexed(messages, key = { _, message -> message.id }) { index, message ->
                MessageRow(message, messages.getOrNull(index + 1), state, directory, session::url,
                    destination.isDirect, canSend, react, retract, manage,
                    onEdit = { chat.draft.edit(message) }, onDelete = { chat.delete(message.id) },
                    onRemovePreview = { chat.removePreview(message.id) },
                    onReact = { emoji, removeOnly -> chat.react(message.id, emoji, removeOnly) },
                    onCovered = onCovered,
                ) { file ->
                    ChatAttachment(session.client, file) { onOpen(file) }
                }
            }
            item(key = "start") {
                Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    val problem = chat.loadError
                    when {
                        problem != null -> {
                            Text(problem, color = Dusk.secondary)
                            if (!chat.unavailable) TextButton(onClick = { chat.load(older = chat.loadingOlder) }) {
                                Text("Try again")
                            }
                        }
                        !history.loaded || history.cursor != null -> CircularProgressIndicator(
                            Modifier.align(Alignment.CenterHorizontally).size(28.dp))
                        else -> {
                            Text(if (destination.isDirect) title else "Welcome to $title", color = Dusk.heading,
                                style = MaterialTheme.typography.headlineSmall, maxLines = 2, overflow = TextOverflow.Ellipsis)
                            val introduction = when (destination) {
                                is ChatDestination.Group -> "This group starts fresh. Messages from other conversations aren’t shared here."
                                is ChatDestination.Peer -> if (id == null && canSend) "Send a message to start this conversation."
                                    else "This is the start of your conversation."
                                is ChatDestination.Channel -> welcomeTopic(title.removePrefix("#"), topic)
                            }
                            if (introduction != null) Text(introduction, color = Dusk.secondary)
                        }
                    }
                }
            }
        }
        if (!following) {
            ElevatedButton(onClick = { scope.launch { list.animateScrollToItem(0) } },
                modifier = Modifier.align(Alignment.CenterHorizontally),
                colors = ButtonDefaults.elevatedButtonColors(containerColor = Dusk.raised, contentColor = Dusk.accent)) {
                Icon(Icons.Default.ArrowDownward, null, Modifier.size(18.dp))
                Text("Jump to latest", Modifier.padding(start = 8.dp))
            }
        }
    }
}

private fun welcomeTopic(name: String, topic: String?): String? {
    val value = topic?.trim()?.takeIf { it.isNotEmpty() } ?: return null
    val words = value.lowercase().split(Regex("\\s+"))
    val title = name.trim().lowercase().split(Regex("\\s+"))
    return value.takeUnless { words == title || words.filter { it != "channel" } == title }
}
