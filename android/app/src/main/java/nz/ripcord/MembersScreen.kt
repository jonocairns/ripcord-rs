package nz.ripcord

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Chat
import androidx.compose.material.icons.automirrored.outlined.ExitToApp
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import uniffi.ripcord.*

@Composable
fun MembersScreen(
    session: Session,
    onBack: () -> Unit,
    onOpen: (ChatDestination) -> Unit,
    blockedOnly: Boolean = false,
    topic: String? = null,
) {
    DirectoryScreen(session, onBack, onOpen, blockedOnly, topic, null, onBack)
}

@Composable
fun GroupSettings(
    session: Session,
    target: ChatDestination,
    onBack: () -> Unit,
    onOpen: (ChatDestination) -> Unit,
    onLeft: () -> Unit,
) {
    DirectoryScreen(session, onBack, onOpen, false, null, target, onLeft)
}

private val Member.section: String
    get() = when (status) {
        PresenceStatus.ONLINE -> "Online"
        PresenceStatus.AWAY, PresenceStatus.IDLE -> "Away"
        else -> "Offline"
    }

internal fun List<Member>.byPresence(query: String): Map<String, List<Member>> {
    val groups = filter { !it.banned && it.name.contains(query.trim(), ignoreCase = true) }
        .sortedBy { it.name.lowercase() }.groupBy { it.section }
    return listOf("Online", "Away", "Offline").mapNotNull { section ->
        groups[section]?.let { section to it }
    }.toMap()
}

@Composable
private fun DirectoryScreen(
    session: Session,
    onBack: () -> Unit,
    onOpen: (ChatDestination) -> Unit,
    blockedOnly: Boolean,
    topic: String?,
    target: ChatDestination?,
    onLeft: () -> Unit,
) {
    val state by session.state.collectAsState()
    val directory = remember(state.members) { MemberDirectory(state.members) }
    val owner = remember(state) { session.client.isOwner() }
    val me = state.me.id
    val group = if (target is ChatDestination.Group) state.directs.firstOrNull {
        it.kind == ChannelKind.GROUP_DIRECT && it.id == target.id
    } else null
    val ids = when (target) {
        is ChatDestination.Peer -> listOf(me, target.id)
        is ChatDestination.Group -> group?.memberIds
        else -> null
    }
    if (target != null && (ids == null || !state.supportsDirects || !target.available(state))) {
        LaunchedEffect(target) { onLeft() }
        return
    }

    var search by rememberSaveable { mutableStateOf("") }
    var selected by rememberSaveable { mutableStateOf<Long?>(null) }
    var account by rememberSaveable { mutableStateOf<Long?>(null) }
    var picking by rememberSaveable { mutableStateOf(false) }
    val reset = directory.byId[account]
    if (reset != null && owner) {
        OwnerReset(session, reset, directory.profileNames.getValue(reset.id), state.me.totpEnabled) { account = null }
        return
    }
    if (picking && ids != null) {
        BackHandler { picking = false }
        DirectPicker(session, { picking = false }, onOpen, ids)
        return
    }

    val sections = remember(directory, ids, blockedOnly, state.blockedUserIds, search) {
        when {
            ids != null -> mapOf("Members" to ids.mapNotNull(directory.byId::get))
            blockedOnly -> mapOf("" to state.blockedUserIds.mapNotNull(directory.byId::get))
            else -> directory.all.byPresence(search)
        }
    }
    val title = when {
        ids != null -> "Conversation details"
        blockedOnly -> "Blocked members"
        else -> "Members"
    }
    fun canMessage(member: Member) = !(target is ChatDestination.Peer && member.id == target.id) &&
        member.id !in state.blockedUserIds && session.client.canSendDirect(member.id)

    Column(Modifier.fillMaxSize().background(Dusk.navigation)) {
        PageHeader(title, onBack)
        if (ids == null && !blockedOnly) MemberSearch(search) { search = it }
        key(search) {
            LazyColumn(contentPadding = PaddingValues(bottom = 16.dp)) {
                if (ids != null) {
                    item {
                        val name = group?.title(me, directory) ?: directory.byId[target?.id]?.name.orEmpty()
                        Text(name, Modifier.padding(16.dp), color = Dusk.heading, style = MaterialTheme.typography.titleLarge)
                        MemberAction("Start new group", Icons.Outlined.GroupAdd,
                            enabled = ids.size < 10 && ids.all { directory.byId[it]?.banned == false } &&
                                session.client.hasPermission(Permission.SEND_MESSAGES),
                        ) { picking = true }
                        if (group != null) GroupActions(session, group, name)
                    }
                } else if (!topic.isNullOrBlank()) {
                    item {
                        MemberHeading("Channel topic")
                        Text(topic.trim(), Modifier.padding(horizontal = 16.dp), color = Dusk.body)
                    }
                }
                if (sections.values.all { it.isEmpty() }) {
                    item { EmptyMembers(if (blockedOnly) "No blocked members" else "No members", search) }
                }
                sections.forEach { (section, members) ->
                    if (section.isNotEmpty()) item { MemberHeading("$section · ${members.size}") }
                    items(members, key = { it.id }) { member ->
                        val actions = member.id != me && (state.supportsDirects || owner)
                        val row = if (actions) Modifier.clickable(onClickLabel = "Member actions") {
                            selected = member.id
                        } else Modifier
                        MemberRow(session, directory, state, member, row) {
                            if (actions && canMessage(member)) {
                                IconButton(onClick = { onOpen(ChatDestination.Peer(member.id)) }) {
                                    Icon(Icons.AutoMirrored.Outlined.Chat, "Message ${member.name}", tint = Dusk.body)
                                }
                            }
                            if (actions) Icon(Icons.AutoMirrored.Outlined.KeyboardArrowRight, null, tint = Dusk.secondary)
                        }
                    }
                }
            }
        }
    }
    val member = directory.byId[selected]
    if (member != null && member.id != me && (state.supportsDirects || owner)) {
        MemberSheet(session, directory, state, member, canMessage(member), owner,
            onClose = { selected = null },
            onMessage = { selected = null; onOpen(ChatDestination.Peer(member.id)) },
            onAccount = { selected = null; account = member.id },
        )
    }
}

@Composable
internal fun MemberSearch(search: String, onChange: (String) -> Unit) {
    val focus = LocalFocusManager.current
    OutlinedTextField(
        value = search, onValueChange = onChange,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        label = { Text("Find a member") }, singleLine = true,
        leadingIcon = { Icon(Icons.Outlined.Search, null) },
        trailingIcon = {
            if (search.isNotEmpty()) IconButton(onClick = { onChange("") }) {
                Icon(Icons.Outlined.Close, "Clear search")
            }
        },
        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search, autoCorrectEnabled = false),
        keyboardActions = KeyboardActions(onSearch = { focus.clearFocus() }),
    )
}

@Composable
internal fun MemberHeading(title: String) {
    Text(title, Modifier.padding(start = 16.dp, top = 16.dp, end = 16.dp, bottom = 4.dp)
        .semantics { heading() }, color = Dusk.secondary, style = MaterialTheme.typography.titleSmall)
}

@Composable
internal fun EmptyMembers(title: String, query: String) {
    Text(if (query.isBlank()) title else "No results for “${query.trim()}”",
        Modifier.padding(24.dp), color = Dusk.secondary, style = MaterialTheme.typography.titleMedium)
}

@Composable
internal fun MemberRow(
    session: Session,
    directory: MemberDirectory,
    state: ClientState,
    member: Member,
    modifier: Modifier = Modifier,
    large: Boolean = false,
    actions: @Composable RowScope.() -> Unit = {},
) {
    val unavailable = member.banned || member.id in state.blockedUserIds
    Row(modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Box {
            MemberAvatar(directory.profileNames[member.id] ?: member.name, member.id, member.avatar?.let(session::url),
                size = if (large) 64.dp else 40.dp)
            if (!unavailable) {
                val color = when (member.status) {
                    PresenceStatus.ONLINE -> Dusk.online
                    PresenceStatus.AWAY, PresenceStatus.IDLE -> Dusk.away
                    else -> Dusk.secondary
                }
                Box(Modifier.align(Alignment.BottomEnd).size(14.dp).background(Dusk.navigation, CircleShape)
                    .padding(2.dp).background(color, CircleShape))
            }
        }
        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
            Text(member.name, color = if (large) Dusk.heading else Dusk.body,
                style = if (large) MaterialTheme.typography.titleLarge else MaterialTheme.typography.titleMedium)
            Text(member.directStatus(state), color = if (unavailable) Dusk.silenced else Dusk.secondary,
                style = MaterialTheme.typography.bodySmall)
        }
        actions()
    }
}

@Composable
private fun MemberAction(
    label: String,
    icon: ImageVector,
    description: String = label,
    enabled: Boolean = true,
    destructive: Boolean = false,
    onClick: () -> Unit,
) {
    val color = when {
        !enabled -> Dusk.secondary
        destructive -> Dusk.danger
        else -> Dusk.accent
    }
    Row(Modifier.fillMaxWidth().clickable(enabled = enabled, onClick = onClick)
        .semantics { contentDescription = description }.heightIn(min = 52.dp).padding(16.dp, 10.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(icon, null, tint = color)
        Text(label, color = color, style = MaterialTheme.typography.titleMedium)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun MemberSheet(
    session: Session, directory: MemberDirectory, state: ClientState, member: Member,
    canMessage: Boolean, owner: Boolean, onClose: () -> Unit, onMessage: () -> Unit, onAccount: () -> Unit,
) {
    val action = rememberMemberAction()
    var confirming by remember { mutableStateOf(false) }
    val blocked = member.id in state.blockedUserIds
    fun changeBlock(value: Boolean) = action.run {
        session.client.setDirectBlock(member.id, value)
        onClose()
    }
    ModalBottomSheet(onDismissRequest = onClose, containerColor = Dusk.chat,
        sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
            MemberRow(session, directory, state, member, large = true)
            if (blocked && state.supportsDirects) {
                MemberAction("Unblock", Icons.Outlined.LockOpen, "Unblock ${member.name}", !action.busy) {
                    changeBlock(false)
                }
                Text("You can’t message each other or start new groups together.",
                    Modifier.padding(horizontal = 16.dp), color = Dusk.secondary)
            } else if (canMessage) {
                MemberAction("Message", Icons.AutoMirrored.Outlined.Chat, "Message ${member.name}", !action.busy, onClick = onMessage)
            }
            if (owner) {
                MemberHeading("Server owner")
                MemberAction("Account access", Icons.Outlined.Key, "Account access for ${member.name}", !action.busy, onClick = onAccount)
                Text("Reset password or two-factor sign-in", Modifier.padding(start = 56.dp, end = 16.dp, bottom = 12.dp),
                    color = Dusk.secondary, style = MaterialTheme.typography.bodyMedium)
            }
            if (!blocked && state.supportsDirects) {
                MemberAction("Block", Icons.Outlined.Block, "Block ${member.name}", !action.busy, destructive = true) {
                    confirming = true
                }
                if (confirming) ConfirmMemberAction("Block ${member.name}?",
                    "You won’t be able to message each other or start new groups together. Existing groups won’t change.",
                    "Block member", { confirming = false }) { changeBlock(true) }
            }
            action.Feedback()
        }
    }
}

@Composable
private fun GroupActions(session: Session, group: DirectSummary, name: String) {
    val action = rememberMemberAction()
    var draft by rememberSaveable { mutableStateOf<String?>(null) }
    var leaving by remember { mutableStateOf(false) }
    val proposed = draft?.trim()
    if (proposed == null) {
        MemberAction("Rename group", Icons.Outlined.Edit, enabled = !action.busy) {
            action.error = null
            draft = group.name.orEmpty()
        }
        MemberAction("Leave group", Icons.AutoMirrored.Outlined.ExitToApp, enabled = !action.busy, destructive = true) { leaving = true }
        if (leaving) ConfirmMemberAction("Leave $name?",
            "You’ll lose access to this conversation and its history on every device.", "Leave", { leaving = false }) {
            // DirectRemoved closes the conversation regardless of which device left.
            action.run { session.client.leaveGroup(group.id) }
        }
    } else {
        val tooLong = proposed.groupNameTooLong()
        fun cancel() { if (!action.busy) { draft = null; action.error = null } }
        BackHandler(onBack = ::cancel)
        OutlinedTextField(draft.orEmpty(), { draft = it; action.error = null }, label = { Text("Group name") },
            modifier = Modifier.fillMaxWidth().padding(16.dp, 4.dp),
            singleLine = true, enabled = !action.busy, isError = tooLong, supportingText = {
                Text(if (tooLong) "Use up to 64 characters." else "Leave blank to use the participants’ names.")
            })
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.End)) {
            TextButton(onClick = ::cancel, enabled = !action.busy) { Text("Cancel") }
            Button(enabled = !tooLong && !action.busy, onClick = {
                action.run {
                    session.client.renameGroup(group.id, proposed.ifEmpty { null })
                    draft = null
                }
            }) { Text("Save") }
        }
    }
    action.Feedback()
}

@Composable
internal fun ConfirmMemberAction(title: String, detail: String, label: String, dismiss: () -> Unit, confirm: () -> Unit) {
    AlertDialog(onDismissRequest = dismiss, title = { Text(title) }, text = { Text(detail) },
        dismissButton = { TextButton(onClick = dismiss) { Text("Cancel") } },
        confirmButton = { TextButton(onClick = { dismiss(); confirm() }) { Text(label, color = Dusk.danger) } })
}

@Composable
internal fun rememberMemberAction(): MemberActionState {
    val scope = rememberCoroutineScope()
    return remember(scope) { MemberActionState(scope) }
}

internal class MemberActionState(private val scope: CoroutineScope) {
    var busy by mutableStateOf(false)
        private set
    var error by mutableStateOf<String?>(null)

    fun run(action: suspend () -> Unit) {
        if (busy) return
        busy = true
        error = null
        scope.launch {
            try {
                action()
            } catch (e: RipcordException) {
                error = errorMessage(e)
            } finally {
                busy = false
            }
        }
    }

    @Composable
    fun Feedback() {
        if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        error?.let { Text(it, Modifier.padding(16.dp, 8.dp), color = Dusk.danger) }
    }
}
