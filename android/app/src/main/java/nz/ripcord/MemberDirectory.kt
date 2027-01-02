package nz.ripcord

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import uniffi.ripcord.ChannelKind
import uniffi.ripcord.ClientState
import uniffi.ripcord.DirectSummary
import uniffi.ripcord.FileRef
import uniffi.ripcord.Member
import uniffi.ripcord.PresenceStatus
import uniffi.ripcord.filePath

/** Disambiguate before filtering. Initials and server messages still use the profile name. */
class MemberDirectory(members: List<Member>) {
    val profileNames = members.associate { it.id to it.name }
    val all: List<Member>
    val byId: Map<Long, Member>
    val directNames: Map<Long, String>

    init {
        val counts = members.groupingBy { it.name.lowercase() }.eachCount()
        all = members.map {
            if (counts[it.name.lowercase()] == 1) it else it.copy(name = "${it.name} #${it.id}")
        }
        byId = all.associateBy { it.id }
        directNames = byId.mapValues { it.value.name }
    }
}

fun DirectSummary.title(me: Long, directory: MemberDirectory): String {
    if (kind == ChannelKind.GROUP_DIRECT) name?.let { return it }
    return memberIds.filter { it != me }.mapNotNull { directory.directNames[it] }
        .joinToString(", ").ifEmpty { "Only you" }
}

fun Member.directStatus(state: ClientState): String = when {
    id in state.blockedUserIds -> "Blocked"
    banned -> "Banned"
    status == PresenceStatus.ONLINE -> "Online"
    status == PresenceStatus.AWAY -> "Away"
    status == PresenceStatus.IDLE -> "Idle"
    else -> "Offline"
}

fun Session.url(file: FileRef): String = url(filePath(file))

fun Session.url(path: String): String = if (path.startsWith('/')) serverUrl.trimEnd('/') + path else ""

@Composable
fun DirectAvatar(
    session: Session,
    directory: MemberDirectory,
    memberIds: List<Long>,
    me: Long,
    group: Boolean,
    size: Dp = 44.dp,
) {
    val others = memberIds.filter { it != me }
    val faces = if (group) (others + me).take(2) else others.take(1)
    Box(Modifier.size(size)) {
        faces.forEachIndexed { index, id ->
            val member = directory.byId[id] ?: return@forEachIndexed
            val alignment = if (index == 0) Alignment.TopStart else Alignment.BottomEnd
            MemberAvatar(
                directory.profileNames.getValue(id), id, member.avatar?.let(session::url),
                Modifier.align(alignment), if (faces.size == 2) size * 0.63f else size,
            )
        }
    }
}
