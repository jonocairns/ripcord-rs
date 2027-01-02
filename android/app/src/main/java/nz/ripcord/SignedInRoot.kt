package nz.ripcord

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Chat
import androidx.compose.material.icons.automirrored.outlined.Logout
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.retain.retain
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import nz.ripcord.voice.VoiceBar
import nz.ripcord.voice.VoiceChannelScreen
import nz.ripcord.voice.VoiceRoomSheet
import uniffi.ripcord.ChannelKind
import uniffi.ripcord.ChannelPermission
import uniffi.ripcord.ClientState
import uniffi.ripcord.Permission

internal enum class HomeTab(val icon: ImageVector) {
    Channels(Icons.Outlined.Tag), Messages(Icons.AutoMirrored.Outlined.Chat), Settings(Icons.Outlined.Settings),
}

internal enum class HomePage { Members, Blocked, Picker, Password, TwoFactor, Notifications, About }

internal data class VoicePreview(val channel: Long, val participant: Long?)

/** Keep navigation in memory for the lifetime of this login, including rotations. */
internal class HomeNavigation {
    var tab by mutableStateOf(HomeTab.Channels)
    var page by mutableStateOf<HomePage?>(null)
    var chat by mutableStateOf<ChatDestination?>(null)
    var call by mutableStateOf<Long?>(null)
    var preview by mutableStateOf<VoicePreview?>(null)
    var serverMenu by mutableStateOf(false)
    var revealUnread by mutableStateOf(false)
    var chatRevision by mutableIntStateOf(0)
    val home get() = chat == null && page == null && call == null
    val credentialEditor get() = page == HomePage.TwoFactor || page == HomePage.Password

    fun back() {
        when {
            call != null -> call = null
            page != null -> page = null
            chat != null -> chat = null
            else -> tab = HomeTab.Channels
        }
    }

    fun open(destination: ChatDestination) {
        tab = if (destination.isDirect) HomeTab.Messages else HomeTab.Channels
        page = null
        chat = destination
        call = null
        preview = null
        serverMenu = false
    }

    fun openChannel(id: Long, state: ClientState, canJoin: (Long) -> Boolean) {
        when (state.channels.firstOrNull { it.id == id }?.kind) {
            ChannelKind.VOICE -> {
                if (!canJoin(id)) return
                serverMenu = false
                preview = null
                call = id
                return
            }
            ChannelKind.TEXT -> open(ChatDestination.Channel(id))
            else -> {
                val target = state.directs.find { it.id == id }?.destination(state.me.id) ?: return
                if (!state.supportsDirects || !target.available(state)) return
                open(target)
            }
        }
        // Reveal even a chat currently covered by its own attachment viewer.
        chatRevision++
    }

    fun reconcile(state: ClientState, canJoinVoice: Boolean) {
        if (!state.supportsDirects) {
            if (tab == HomeTab.Messages) tab = HomeTab.Channels
            if (page == HomePage.Picker || page == HomePage.Blocked) page = null
        }
        chat?.let {
            if (!it.available(state) || (it.isDirect && !state.supportsDirects)) {
                chat = null
                page = null
            }
        }
        fun accessible(id: Long): Boolean {
            val room = state.channels.find { it.id == id && it.kind == ChannelKind.VOICE } ?: return false
            if (!canJoinVoice) return false
            if (!room.`private`) return true
            // A private room becoming public loses its grants before the channel update arrives.
            val grants = state.channelPermissions.find { it.channelId == id }?.permissions ?: return true
            return ChannelPermission.VIEW_CHANNEL in grants && ChannelPermission.JOIN in grants
        }
        call?.let { if (!accessible(it)) call = null }
        preview?.let { if (!accessible(it.channel)) preview = null }
    }
}

@Composable
fun SignedInRoot(session: Session) {
    val state by session.state.collectAsStateWithLifecycle()
    val pending by session.pendingChannel.collectAsStateWithLifecycle()
    val directory = remember(state.members) { MemberDirectory(state.members) }
    val nav = retain(session) { HomeNavigation() }
    val lists = rememberSaveableStateHolder()
    LaunchedEffect(state) {
        nav.reconcile(state, session.client.hasPermission(Permission.JOIN_VOICE_CHANNELS))
    }
    // Never discard recovery codes in response to an incoming notification.
    LaunchedEffect(pending, nav.credentialEditor) {
        if (!nav.credentialEditor) pending?.let { id ->
            nav.openChannel(id, state) { session.client.hasChannelPermission(it, Permission.JOIN_VOICE_CHANNELS) }
            session.consumeChannel(id)
        }
    }
    BackHandler(!nav.home || nav.tab != HomeTab.Channels, nav::back)
    val call = nav.call
    val chat = nav.chat
    val bar: @Composable () -> Unit = {
        VoiceBar(session, onOpen = { id ->
            if (nav.credentialEditor) session.openChannel(id) else nav.call = id
        })
    }
    Column(Modifier.fillMaxSize().background(Dusk.navigation)
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom))) {
        if (nav.home) {
            Home(session, state, directory, nav, lists, bar)
        } else {
            Box(Modifier.fillMaxWidth().weight(1f).statusBarsPadding(), contentAlignment = Alignment.TopCenter) {
                if (chat != null) key(nav.chatRevision) {
                    // Preserve loaded history and the reader’s anchor, but never expose the
                    // covered chat to taps, accessibility services or read receipts.
                    val covered = nav.page != null || call != null
                    val modifier = if (!covered) Modifier else Modifier.clearAndSetSemantics {}.layout { _, constraints ->
                        layout(constraints.minWidth, constraints.minHeight) {}
                    }
                    ChatScreen(session, state, chat, nav::back,
                        onMembers = { nav.page = HomePage.Members },
                        onInbox = {
                            nav.tab = HomeTab.Messages
                            nav.revealUnread = true
                            nav.chat = null
                        }, modifier = modifier, covered = covered)
                }
                if (call != null) {
                    key(call) { VoiceChannelScreen(session, directory, call, nav::back) }
                } else when (nav.page) {
                    HomePage.Password -> ChangePasswordScreen(session, false, nav::back)
                    HomePage.TwoFactor -> TwoFactorScreen(session, nav::back)
                    HomePage.Notifications -> NotificationSettingsScreen(session, state, nav::back)
                    HomePage.About -> AboutScreen(nav::back)
                    HomePage.Picker -> DirectPicker(session, nav::back, nav::open)
                    HomePage.Members, HomePage.Blocked -> {
                        if (chat != null && chat.isDirect) {
                            GroupSettings(session, chat, nav::back, nav::open, onLeft = {
                                nav.chat = null
                                nav.page = null
                            })
                        } else {
                            val topic = state.channels.find { it.id == chat?.id }?.topic
                            MembersScreen(session, nav::back, nav::open, nav.page == HomePage.Blocked, topic)
                        }
                    }
                    null -> Unit
                }
            }
            bar()
        }
    }
    if (nav.serverMenu) ServerMenu(session, state, nav)
    nav.preview?.let { preview ->
        VoiceRoomSheet(session, directory, preview.channel, preview.participant,
            onDismiss = { nav.preview = null }, onOpenCall = {
                nav.preview = null
                nav.call = preview.channel
            })
    }
}

@Composable
private fun Home(
    session: Session,
    state: ClientState,
    directory: MemberDirectory,
    nav: HomeNavigation,
    lists: SaveableStateHolder,
    bar: @Composable () -> Unit,
) {
    val reads = remember(state.readStates) { state.readStates.associateBy { it.channelId } }
    val warning by session.reconnectWarning.collectAsStateWithLifecycle()
    val joined by session.voice.channelId.collectAsStateWithLifecycle()
    val canSend = remember(state) { session.client.hasPermission(Permission.SEND_MESSAGES) }
    val tabs = HomeTab.entries.filter { it != HomeTab.Messages || state.supportsDirects }
    val counts = mapOf(
        HomeTab.Channels to state.channels.sumOf { reads[it.id]?.unreadCount ?: 0L },
        HomeTab.Messages to state.directs.sumOf { reads[it.id]?.unreadCount ?: 0L },
    )
    val channels = nav.tab == HomeTab.Channels
    HomeHeader(if (channels) state.server.name else nav.tab.name, if (channels) ({ nav.serverMenu = true }) else null) {
        if (nav.tab == HomeTab.Messages) {
            IconButton({ nav.page = HomePage.Picker }, enabled = canSend,
                colors = IconButtonDefaults.iconButtonColors(containerColor = Dusk.headerAction, contentColor = Dusk.heading)) {
                Icon(Icons.Outlined.Edit, "New message")
            }
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize().clip(RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp))
        .background(Dusk.navigation)) {
        val rail = maxWidth >= 600.dp
        Row(Modifier.fillMaxSize()) {
            if (rail) NavigationRail(containerColor = Dusk.dock, windowInsets = WindowInsets(0)) {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    tabs.forEach { tab ->
                        NavigationRailItem(nav.tab == tab, { nav.tab = tab },
                            icon = { TabIcon(tab, counts[tab] ?: 0L) }, label = { TabLabel(tab) })
                    }
                }
            }
            Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                if (warning && nav.tab != HomeTab.Settings) {
                    Text("Reconnecting…", Modifier.fillMaxWidth().background(Dusk.dangerSurface)
                        .padding(20.dp, 12.dp).semantics { liveRegion = LiveRegionMode.Polite }, color = Dusk.danger)
                }
                Box(Modifier.weight(1f).widthIn(max = 720.dp)) {
                    lists.SaveableStateProvider(nav.tab.name) {
                        when (nav.tab) {
                            HomeTab.Channels -> Channels(session, state, directory, reads, joined,
                                { nav.page = HomePage.Members }, nav::open, { id, user -> nav.preview = VoicePreview(id, user) })
                            HomeTab.Messages -> Inbox(session, state, directory, reads, canSend, nav.revealUnread,
                                { nav.revealUnread = false }, { nav.page = HomePage.Picker }, nav::open)
                            HomeTab.Settings -> HomeSettings(session, state, warning,
                                { nav.page = HomePage.Password }, { nav.page = HomePage.TwoFactor },
                                { nav.page = HomePage.Notifications }, { nav.page = HomePage.About })
                        }
                    }
                }
                bar()
                if (!rail) HomeDock(tabs, nav.tab, counts) { nav.tab = it }
            }
        }
    }
}

@Composable
internal fun HomeDock(tabs: List<HomeTab>, selected: HomeTab, counts: Map<HomeTab, Long>, onSelect: (HomeTab) -> Unit) {
    Surface(Modifier.padding(horizontal = 12.dp, vertical = 6.dp), shape = CircleShape,
        color = Dusk.dock, border = BorderStroke(1.dp, Dusk.rule)) {
        Row(Modifier.fillMaxWidth().padding(4.dp).selectableGroup()) {
            tabs.forEach { tab ->
                val active = tab == selected
                val ink = if (active) Dusk.accent else Dusk.secondary
                val count = counts[tab] ?: 0L
                Column(Modifier.weight(1f).clip(CircleShape)
                    .background(if (active) Dusk.controlHighlight else Dusk.dock)
                    .selectable(active, role = Role.Tab) { onSelect(tab) }
                    .semantics { if (count > 0) stateDescription = "$count unread" }
                    .heightIn(min = 54.dp).padding(vertical = 5.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(2.dp, Alignment.CenterVertically)) {
                    Box(Modifier.fillMaxWidth()) {
                        Icon(tab.icon, null, Modifier.align(Alignment.Center).size(24.dp), tint = ink)
                        // Start beyond the centred icon, without letting the count shift it.
                        if (count > 0) Box(Modifier.align(Alignment.TopEnd).fillMaxWidth(.5f)
                            .padding(start = 14.dp, end = 10.dp)
                            .offset(y = if (LocalDensity.current.fontScale > 1.3f) 1.dp else (-2).dp)) {
                            Box(Modifier.clearAndSetSemantics {}.height(18.dp).widthIn(min = 18.dp)
                                .background(Dusk.badge, CircleShape).padding(horizontal = 3.dp),
                                contentAlignment = Alignment.Center) {
                                Text(if (count > 99) "99+" else count.toString(), color = Dusk.onBadge,
                                    style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.Bold,
                                    lineHeight = 1.2.em, letterSpacing = 0.sp, maxLines = 1,
                                    autoSize = TextAutoSize.StepBased(5.sp, 11.sp))
                            }
                        }
                    }
                    Text(tab.name, Modifier.padding(horizontal = 8.dp), color = ink,
                        style = MaterialTheme.typography.labelMedium, maxLines = 1,
                        autoSize = TextAutoSize.StepBased(7.sp, 12.sp))
                }
            }
        }
    }
}

@Composable
private fun TabLabel(tab: HomeTab) {
    Text(tab.name, Modifier.padding(horizontal = 4.dp), maxLines = 1, autoSize = TextAutoSize.StepBased(8.sp, 12.sp))
}

@Composable
private fun TabIcon(tab: HomeTab, count: Long) {
    if (count > 0 && LocalDensity.current.fontScale > 1.3f) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Icon(tab.icon, null)
            UnreadBadge(count)
        }
    } else {
        BadgedBox(badge = { UnreadBadge(count) }) { Icon(tab.icon, null) }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ServerMenu(session: Session, state: ClientState, nav: HomeNavigation) {
    ModalBottomSheet(onDismissRequest = { nav.serverMenu = false }) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
            Text(state.server.name, Modifier.padding(horizontal = 20.dp, vertical = 8.dp).semantics { heading() },
                style = MaterialTheme.typography.titleLarge, color = Dusk.heading)
            SettingsAction("Members", Icons.Outlined.People) {
                nav.serverMenu = false
                nav.page = HomePage.Members
            }
            if (state.supportsDirects) SettingsAction("Blocked members", Icons.Outlined.Block) {
                nav.serverMenu = false
                nav.page = HomePage.Blocked
            }
            HorizontalDivider(color = Dusk.rule)
            SettingsAction("Sign out", Icons.AutoMirrored.Outlined.Logout, destructive = true, onClick = session::signOut)
        }
    }
}
