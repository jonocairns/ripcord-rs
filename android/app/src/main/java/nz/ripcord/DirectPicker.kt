package nz.ripcord

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.retain.retain
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import uniffi.ripcord.ChannelKind
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.DirectSummary
import uniffi.ripcord.Permission

internal fun String.groupNameTooLong() = codePointCount(0, length) > 64

/** A new group never edits the membership or shares the history of the old one. */
internal class DirectRecipients(
    me: Long, including: List<Long>?, picked: List<Long>, name: String, directs: List<DirectSummary>,
) {
    val fixed = including.orEmpty().toSet() - me
    val selected = fixed + picked
    val group = including != null || selected.size > 1
    val groupName = name.trim().takeIf { group && it.isNotEmpty() }
    val tooLong = groupName?.groupNameTooLong() == true
    val full = selected.size >= 9
    val valid = !tooLong && selected.size > fixed.size && selected.size <= 9 && (!group || selected.size >= 2)
    val suggestName = valid && group && groupName == null && directs.any {
        it.kind == ChannelKind.GROUP_DIRECT && it.memberIds.toSet() == selected + me
    }
}

@Composable
fun DirectPicker(
    session: Session,
    onBack: () -> Unit,
    onOpen: (ChatDestination) -> Unit,
    including: List<Long>? = null,
) {
    val state by session.state.collectAsState()
    val status by session.status.collectAsState()
    val directory = remember(state.members) { MemberDirectory(state.members) }
    val me = state.me.id
    var search by rememberSaveable { mutableStateOf("") }
    var picked by rememberSaveable { mutableStateOf(listOf<Long>()) }
    var name by rememberSaveable { mutableStateOf("") }
    val recipients = DirectRecipients(me, including, picked, name, state.directs)
    val action = retain(session) { MemberActionState(session.scope) }
    var created by retain(session) { mutableStateOf<Long?>(null) }
    val locked = action.busy || created != null
    val focus = LocalFocusManager.current
    val list = rememberLazyListState()
    val query = search.trim()
    val fixed = recipients.fixed.mapNotNull(directory.byId::get).filter { it.name.contains(query, ignoreCase = true) }
    val available = remember(directory, me, recipients.fixed, query) {
        directory.all.filter { it.id != me && it.id !in recipients.fixed }.byPresence(query).values.flatten()
    }
    val warning = when {
        !session.client.hasPermission(Permission.SEND_MESSAGES) -> "You don’t have permission to send messages on this server."
        recipients.selected.any { it in state.blockedUserIds } -> "Unblock the selected member to include them."
        !recipients.selected.all(session.client::canSendDirect) -> "A selected member is unavailable."
        recipients.tooLong -> "Use up to 64 characters for the group name."
        status != ConnectionStatus.Connected -> "Reconnecting…"
        else -> null
    }
    // The membership update can arrive before or after the RPC returns.
    val ready = state.directs.firstOrNull { it.id == created }?.id
    LaunchedEffect(ready) { if (ready != null) onOpen(ChatDestination.Group(ready)) }
    BackHandler(enabled = action.busy) {}

    fun toggle(id: Long) {
        if (id in recipients.fixed || locked) return
        picked = if (id in picked) picked - id else picked + id
        action.error = null
        focus.clearFocus()
        search = ""
        list.requestScrollToItem(0)
    }

    Column(Modifier.fillMaxSize().background(Dusk.navigation)) {
        PageHeader(if (including == null) "New message" else "Start new group", { if (!action.busy) onBack() })
        LazyColumn(Modifier.weight(1f), state = list) {
            item(key = "search") { MemberSearch(search) { search = it } }
            if (including != null && query.isEmpty()) item {
                Text("This starts a separate group. Previous messages stay here.", Modifier.padding(16.dp, 8.dp),
                    color = Dusk.secondary, style = MaterialTheme.typography.bodyMedium)
            }
            if (recipients.selected.isNotEmpty()) item(key = "chips") {
                RecipientChips(directory, recipients, locked, ::toggle)
            }
            if (recipients.group) item(key = "groupName") {
                OutlinedTextField(name, { name = it; action.error = null },
                    modifier = Modifier.fillMaxWidth().padding(16.dp, 4.dp), label = { Text("Group name (optional)") },
                    singleLine = true, enabled = !locked, isError = recipients.tooLong)
                if (recipients.suggestName && warning == null) {
                    Text("You already have a group with these people. A name can help tell them apart.",
                        Modifier.padding(16.dp, 4.dp), color = Dusk.secondary, style = MaterialTheme.typography.bodySmall)
                }
            }
            if (fixed.isNotEmpty()) item { MemberHeading("Already in this conversation") }
            items(fixed + available, key = { it.id }) { member ->
                val id = member.id
                val included = id in recipients.fixed
                val blocked = id in state.blockedUserIds
                val checked = id in picked
                val enabled = !locked && (checked || !recipients.full)
                if (including != null && member == available.firstOrNull()) MemberHeading("Choose more people")
                if (included || blocked) {
                    MemberRow(session, directory, state, member) {
                        if (blocked) TextButton(enabled = !locked,
                            modifier = Modifier.semantics { contentDescription = "Unblock ${member.name}" },
                            onClick = { action.run { session.client.setDirectBlock(id, false) } },
                        ) { Text("Unblock") }
                        if (included) Icon(Icons.Outlined.Lock, "Included, can’t remove", tint = Dusk.secondary)
                    }
                } else {
                    MemberRow(session, directory, state, member,
                        Modifier.background(if (checked) Dusk.selected else Dusk.navigation)
                            .toggleable(checked, enabled, Role.Checkbox) { toggle(id) },
                    ) { Checkbox(checked, onCheckedChange = null, enabled = enabled) }
                }
            }
            if (available.isEmpty() && (query.isEmpty() || fixed.isEmpty())) {
                item { EmptyMembers("No other members to choose from.", query) }
            }
        }
        HorizontalDivider(color = Dusk.rule)
        if (warning != null) Text(warning, Modifier.padding(16.dp, 4.dp), color = Dusk.danger)
        action.Feedback()
        Row(Modifier.fillMaxWidth().padding(16.dp, 8.dp), horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Text("${recipients.selected.size} of 9", color = Dusk.secondary, style = MaterialTheme.typography.labelLarge)
            Button(modifier = Modifier.weight(1f), enabled = !locked && recipients.valid && warning == null,
                onClick = {
                    focus.clearFocus()
                    if (!recipients.group) {
                        onOpen(ChatDestination.Peer(recipients.selected.single()))
                    } else action.run {
                        created = session.client.createGroup(recipients.selected.sorted(), recipients.groupName).id
                    }
                },
            ) { Text(if (recipients.group) "Start new group" else "Message") }
        }
    }
}

@Composable
private fun RecipientChips(directory: MemberDirectory, recipients: DirectRecipients, locked: Boolean, remove: (Long) -> Unit) {
    val chips = rememberLazyListState()
    LaunchedEffect(recipients.selected.size) { chips.scrollToItem(recipients.selected.size - 1) }
    LazyRow(state = chips, contentPadding = PaddingValues(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        items(recipients.selected.toList(), key = { it }) { id ->
            val name = directory.byId[id]?.name ?: "Unavailable member"
            val fixed = id in recipients.fixed
            InputChip(selected = !fixed, enabled = !locked && !fixed, onClick = { remove(id) },
                colors = InputChipDefaults.inputChipColors(disabledLabelColor = Dusk.secondary,
                    disabledTrailingIconColor = Dusk.secondary),
                modifier = Modifier.semantics { contentDescription = if (fixed) "$name, included, can’t remove" else "Remove $name" },
                label = { Text(name, Modifier.widthIn(max = 160.dp), maxLines = 1, overflow = TextOverflow.Ellipsis) },
                trailingIcon = { Icon(if (fixed) Icons.Outlined.Lock else Icons.Outlined.Close, null, Modifier.size(18.dp)) })
        }
    }
}
