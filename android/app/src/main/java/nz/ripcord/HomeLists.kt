package nz.ripcord

import android.text.format.DateUtils
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.automirrored.outlined.VolumeUp
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material.icons.outlined.Tag
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import nz.ripcord.voice.VoiceSeats
import uniffi.ripcord.*

internal fun ClientState.channelSections(canJoin: (Long) -> Boolean): List<Pair<Category?, List<Channel>>> {
    val visible = channels.filter { it.kind == ChannelKind.TEXT || (it.kind == ChannelKind.VOICE && canJoin(it.id)) }
        .groupBy { it.categoryId }
    return (listOf(null) + categories).mapNotNull { category -> visible[category?.id]?.let { category to it } }
}

@Composable
internal fun Channels(
    session: Session,
    state: ClientState,
    directory: MemberDirectory,
    reads: Map<Long, ReadState>,
    joined: Long?,
    onMembers: () -> Unit,
    onChat: (ChatDestination) -> Unit,
    onVoice: (Long, Long?) -> Unit,
) {
    val sections = remember(state) {
        state.channelSections { session.client.hasChannelPermission(it, Permission.JOIN_VOICE_CHANNELS) }
    }
    val emojis = remember(state.emojis) { state.emojis.associate { it.id to it.name } }
    var dismissed by rememberSaveable(state.me.resetNotices) { mutableStateOf(false) }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 16.dp)) {
        item { OnlineStrip(session, state.me.id, directory, onMembers) }
        if (!dismissed && state.me.resetNotices.isNotEmpty()) item {
            Row(Modifier.padding(start = 20.dp, end = 8.dp, top = 12.dp)) {
                Text(state.me.resetNotices.joinToString("\n"), Modifier.weight(1f))
                IconButton({ dismissed = true }) { Icon(Icons.Outlined.Close, "Dismiss") }
            }
        }
        if (sections.isEmpty()) item {
            Text("No channels available. Ask a server admin for access.", Modifier.padding(20.dp), color = Dusk.secondary)
        }
        for ((category, channels) in sections) {
            if (category != null) stickyHeader(key = "category-${category.id}") {
                Text(category.name, Modifier.fillMaxWidth().background(Dusk.navigation)
                    .padding(start = 20.dp, end = 20.dp, top = 16.dp, bottom = 4.dp).semantics { heading() },
                    style = MaterialTheme.typography.titleSmall, color = Dusk.heading,
                    maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
            for (channel in channels) {
                val voice = channel.kind == ChannelKind.VOICE
                item(key = channel.id) {
                    val read = reads[channel.id]
                    val unread = read?.unreadCount ?: 0L
                    val active = channel.id == joined
                    val ink = when {
                        active -> Dusk.online
                        unread > 0 -> Dusk.heading
                        else -> Dusk.secondary
                    }
                    Row(Modifier.fillMaxWidth().clickable(role = Role.Button) {
                        if (voice) onVoice(channel.id, null) else onChat(ChatDestination.Channel(channel.id))
                    }.heightIn(min = 50.dp).padding(horizontal = 20.dp, vertical = 8.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                        if (voice) Icon(Icons.AutoMirrored.Outlined.VolumeUp, "Voice channel", tint = ink)
                        else Icon(Icons.Outlined.Tag, "Text channel", tint = ink)
                        Column(Modifier.weight(1f)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(channel.name, Modifier.weight(1f, fill = false), color = ink,
                                    style = MaterialTheme.typography.titleMedium,
                                    fontWeight = if (active || unread > 0) FontWeight.Bold else FontWeight.Medium)
                                if (channel.`private`) Icon(Icons.Outlined.Lock, "Private",
                                    Modifier.padding(start = 6.dp).size(16.dp), tint = Dusk.secondary)
                            }
                            if (unread > 0) read?.preview?.let { snippet ->
                                val name = directory.profileNames[snippet.userId] ?: "Deleted user"
                                val avatar = directory.byId[snippet.userId]?.avatar?.let(session::url)
                                val text = remember(snippet, directory, emojis) {
                                    messagePreview(snippet.content, directory.profileNames, emojis)
                                }
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    MemberAvatar(name, snippet.userId, avatar, size = 18.dp)
                                    Text("$name: $text", Modifier.padding(start = 5.dp), maxLines = 1,
                                        overflow = TextOverflow.Ellipsis, color = Dusk.secondary,
                                        style = MaterialTheme.typography.bodySmall)
                                }
                            }
                        }
                        if (active) Text("In voice", color = ink, style = MaterialTheme.typography.labelMedium)
                        else UnreadBadge(unread)
                    }
                    if (voice) VoiceSeats(session, directory, channel.id, { onVoice(channel.id, it) })
                }
            }
        }
    }
}

@Composable
private fun OnlineStrip(session: Session, me: Long, directory: MemberDirectory, onMembers: () -> Unit) {
    val members = remember(directory) { directory.all.filterNot { it.banned } }
    val online = remember(members, me) {
        members.filter { it.status == PresenceStatus.ONLINE }.sortedWith(compareBy({ it.id == me }, { it.name.lowercase() }))
    }
    val others = online.count { it.id != me }
    val summary = when {
        online.isEmpty() -> "No one online"
        others == 0 -> "Just you online"
        others == 1 -> "1 other online"
        else -> "$others others online"
    }
    Row(Modifier.fillMaxWidth().clickable(onClickLabel = "Open Members", role = Role.Button, onClick = onMembers)
        .padding(horizontal = 20.dp, vertical = 16.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        if (online.isNotEmpty()) Row(horizontalArrangement = Arrangement.spacedBy((-10).dp)) {
            for (member in online.take(if (LocalDensity.current.fontScale > 1.2f) 1 else 4)) {
                MemberAvatar(directory.profileNames.getValue(member.id), member.id, member.avatar?.let(session::url),
                    Modifier.border(2.dp, Dusk.navigation, CircleShape), 34.dp)
            }
        }
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(9.dp).background(if (online.isEmpty()) Dusk.secondary else Dusk.online, CircleShape))
                Text(summary, Modifier.padding(start = 6.dp), style = MaterialTheme.typography.titleSmall)
            }
            Text(if (members.size == 1) "1 member" else "${members.size} members",
                style = MaterialTheme.typography.bodySmall, color = Dusk.secondary)
        }
        Icon(Icons.AutoMirrored.Outlined.KeyboardArrowRight, null, tint = Dusk.secondary)
    }
    HorizontalDivider(Modifier.padding(horizontal = 20.dp), color = Dusk.rule)
}

internal fun DirectSummary.destination(me: Long): ChatDestination? = when (kind) {
    ChannelKind.DIRECT -> memberIds.firstOrNull { it != me }?.let { ChatDestination.Peer(it) }
    ChannelKind.GROUP_DIRECT -> ChatDestination.Group(id)
    else -> null
}

/** Preserve activity order. Unread rows don't take a recent slot. */
internal fun List<DirectSummary>.compactInbox(reads: Map<Long, ReadState>): List<DirectSummary> {
    var recent = 0
    return filter { (reads[it.id]?.unreadCount ?: 0) > 0 || recent++ < 6 }
}

@Composable
internal fun Inbox(
    session: Session,
    state: ClientState,
    directory: MemberDirectory,
    reads: Map<Long, ReadState>,
    canSend: Boolean,
    revealUnread: Boolean,
    onRevealed: () -> Unit,
    onNewMessage: () -> Unit,
    onChat: (ChatDestination) -> Unit,
) {
    val list = rememberLazyListState()
    var showAll by rememberSaveable { mutableStateOf(false) }
    val compact = remember(state.directs, reads) { state.directs.compactInbox(reads) }
    val rows = if (showAll) state.directs else compact
    val stacked = LocalDensity.current.fontScale > 1.2f
    val context = LocalContext.current
    LaunchedEffect(revealUnread) {
        if (revealUnread) {
            val index = rows.indexOfFirst { (reads[it.id]?.unreadCount ?: 0) > 0 }
            if (index >= 0) list.scrollToItem(if (canSend) index else index + 1)
            onRevealed()
        }
    }
    LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(vertical = 12.dp)) {
        if (!canSend || rows.isEmpty()) item {
            Column(Modifier.padding(horizontal = 20.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (rows.isEmpty()) Text("No conversations yet.", color = Dusk.secondary)
                if (canSend) Button(onNewMessage) { Text("New message") }
                else Text("You don’t have permission to send messages on this server.", color = Dusk.secondary)
            }
        }
        items(rows, key = { it.id }) { direct ->
            val me = state.me.id
            val destination = direct.destination(me) ?: return@items
            val group = destination is ChatDestination.Group
            val peer = if (group) null else directory.byId[destination.id] ?: return@items
            val count = direct.memberIds.size
            val subtitle = peer?.directStatus(state) ?: if (count == 1) "1 member" else "$count members"
            val unread = reads[direct.id]?.unreadCount ?: 0L
            val date = direct.lastMessageAt ?: direct.createdAt
            val flags = if (DateUtils.isToday(date)) DateUtils.FORMAT_SHOW_TIME
                else DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_ABBREV_MONTH
            val time = DateUtils.formatDateTime(context, date, flags)
            Row(Modifier.fillMaxWidth().clickable(role = Role.Button) { onChat(destination) }
                .padding(horizontal = 20.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Box {
                    DirectAvatar(session, directory, direct.memberIds, me, group)
                    if (peer != null && !peer.banned && peer.id !in state.blockedUserIds) {
                        val color = when (peer.status) {
                            PresenceStatus.ONLINE -> Dusk.online
                            PresenceStatus.AWAY, PresenceStatus.IDLE -> Dusk.away
                            else -> Dusk.secondary
                        }
                        Box(Modifier.align(Alignment.BottomEnd).size(14.dp).background(color, CircleShape)
                            .border(2.dp, Dusk.navigation, CircleShape))
                    }
                }
                Column(Modifier.weight(1f)) {
                    Text(direct.title(me, directory), color = if (unread > 0) Dusk.heading else Dusk.body,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = if (unread > 0) FontWeight.Bold else FontWeight.Medium,
                        maxLines = if (stacked) Int.MAX_VALUE else 1, overflow = TextOverflow.Ellipsis)
                    Text(subtitle, style = MaterialTheme.typography.bodySmall, color = Dusk.secondary)
                    if (stacked) Text(time, style = MaterialTheme.typography.bodySmall, color = Dusk.secondary)
                }
                Column(horizontalAlignment = Alignment.End) {
                    if (!stacked) Text(time, style = MaterialTheme.typography.bodySmall, color = Dusk.secondary)
                    UnreadBadge(unread)
                }
            }
        }
        if (compact.size < state.directs.size) item {
            TextButton({ showAll = !showAll }, Modifier.padding(start = 66.dp)) {
                Text(if (showAll) "Show less" else "Show all (${state.directs.size})")
            }
        }
    }
}

@Composable
internal fun UnreadBadge(count: Long) {
    if (count > 0) Badge(Modifier.clearAndSetSemantics { contentDescription = "$count unread" },
        containerColor = Dusk.badge, contentColor = Dusk.onBadge) {
        Text(if (count > 99) "99+" else count.toString(), fontWeight = FontWeight.Bold)
    }
}
