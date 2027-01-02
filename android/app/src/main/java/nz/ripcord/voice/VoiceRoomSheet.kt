package nz.ripcord.voice

import android.Manifest.permission.POST_NOTIFICATIONS
import android.Manifest.permission.RECORD_AUDIO
import android.content.Context
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestMultiplePermissions
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import nz.ripcord.Dusk
import nz.ripcord.MemberAvatar
import nz.ripcord.MemberDirectory
import nz.ripcord.Session
import uniffi.ripcord.ChannelPermission
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.Permission

internal data class VoiceRoom(
    val id: Long, val name: String, val faces: List<VoiceFace>, val call: CallState,
    val connected: Boolean, val canJoin: Boolean, val canSpeak: Boolean,
) {
    val joined get() = call.channelId == id
    val joining get() = call.joiningChannel == id
}

@Composable
internal fun Session.voiceRoom(directory: MemberDirectory, id: Long): VoiceRoom? {
    val snapshot by state.collectAsStateWithLifecycle()
    val channel = snapshot.channels.find { it.id == id } ?: return null
    val call by voice.call.collectAsStateWithLifecycle()
    val connection by status.collectAsStateWithLifecycle()
    val canJoin = remember(snapshot, id) { client.hasChannelPermission(id, Permission.JOIN_VOICE_CHANNELS) }
    val canSpeak = !channel.`private` || snapshot.channelPermissions.any {
        it.channelId == id && ChannelPermission.SPEAK in it.permissions
    }
    return VoiceRoom(id, channel.name, faces(directory, id, snapshot.voice, snapshot.me.id, call), call,
        connection == ConnectionStatus.Connected, canJoin, canSpeak)
}

internal class JoinChoice(val muted: Boolean, val selectMuted: (Boolean) -> Unit, val join: () -> Unit)

@Composable
internal fun Session.joinChoice(room: VoiceRoom): JoinChoice {
    var muted by rememberSaveable(room.id, room.canSpeak, room.joined) { mutableStateOf(true) }
    val context = LocalContext.current
    fun join() {
        if (status.value != ConnectionStatus.Connected || voice.call.value.joiningChannel != null ||
            !client.hasChannelPermission(room.id, Permission.JOIN_VOICE_CHANNELS)) return
        val denied = !muted && room.canSpeak && !voice.micPermissionGranted()
        if (denied) {
            muted = true
            Toast.makeText(context, "Joining muted because microphone access was denied.", Toast.LENGTH_LONG).show()
        }
        voice.join(room.id, muted = muted || !room.canSpeak)
    }
    // Notification permission is optional, even when Android denies the whole request.
    val permissions = rememberLauncherForActivityResult(RequestMultiplePermissions()) { join() }
    return JoinChoice(muted, { muted = it }) {
        val prefs = context.getSharedPreferences("ripcord", Context.MODE_PRIVATE)
        val request = buildList {
            if (!muted && room.canSpeak && !voice.micPermissionGranted()) add(RECORD_AUDIO)
            if (!prefs.getBoolean("askedCallNotifications", false)) {
                prefs.edit().putBoolean("askedCallNotifications", true).apply()
                if (context.checkSelfPermission(POST_NOTIFICATIONS) != PERMISSION_GRANTED) add(POST_NOTIFICATIONS)
            }
        }
        if (request.isEmpty()) join() else permissions.launch(request.toTypedArray())
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun VoiceRoomSheet(
    session: Session, directory: MemberDirectory, channelId: Long, participant: Long? = null,
    onDismiss: () -> Unit, onOpenCall: () -> Unit,
) {
    val room = session.voiceRoom(directory, channelId) ?: return
    var selected by rememberSaveable(channelId, participant) { mutableStateOf(participant) }
    var wasJoined by rememberSaveable(channelId) { mutableStateOf(room.joined) }
    LaunchedEffect(room.joined) {
        if (!wasJoined && room.joined) onDismiss()
        wasJoined = room.joined
    }
    val voice = session.voice
    val close = {
        if (voice.call.value.joiningChannel == channelId) voice.leave()
        onDismiss()
    }
    ModalBottomSheet(onDismissRequest = close, containerColor = Dusk.chat,
        sheetState = rememberBottomSheetState(SheetValue.Hidden, setOf(SheetValue.Hidden, SheetValue.Expanded))) {
        // Cancel before the sheet's hide animation can race the completion of the join.
        BackHandler(enabled = room.joining, onBack = close)
        VoiceRoomContent(room, selected, session.joinChoice(room), { selected = it }, voice::toggleMuteForMe,
            close, onOpenCall, onLeave = { voice.leave(); onDismiss() })
    }
}

@Composable
internal fun VoiceRoomContent(
    room: VoiceRoom, selected: Long?, choice: JoinChoice, onSelect: (Long?) -> Unit,
    onMuteForMe: (Long) -> Unit, onClose: () -> Unit, onOpenCall: () -> Unit, onLeave: () -> Unit,
) {
    val face = room.faces.find { it.id == selected }
    Column(Modifier.fillMaxWidth()) {
        Row(Modifier.padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            if (face == null) Icon(Icons.AutoMirrored.Filled.VolumeUp, null, tint = Dusk.accent)
            Text(if (face == null) room.name else "Profile", Modifier.weight(1f).semantics { heading() },
                style = MaterialTheme.typography.titleLarge, color = Dusk.heading,
                maxLines = 2, overflow = TextOverflow.Ellipsis)
            IconButton(onClose) { Icon(Icons.Default.Close, if (room.joining) "Cancel join" else "Close") }
        }
        if (face != null) {
            Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    MemberAvatar(face.name, face.id, face.image, size = 48.dp)
                    Column {
                        Text(face.profile, style = MaterialTheme.typography.titleMedium, color = Dusk.heading)
                        Text((listOf("In ${room.name}") + face.indicators).joinToString(" · "),
                            style = MaterialTheme.typography.bodyMedium, color = Dusk.secondary)
                    }
                }
                if (!face.mine && room.joined) {
                    FilledTonalButton({ onMuteForMe(face.id) }, Modifier.fillMaxWidth().heightIn(min = 48.dp),
                        shape = RoundedCornerShape(12.dp)) {
                        Text(if (face.mutedForMe) "Unmute for me" else "Mute for me",
                            color = if (face.mutedForMe) Dusk.silenced else Dusk.body)
                    }
                }
                Button({ onSelect(null) }, Modifier.fillMaxWidth().heightIn(min = 48.dp), shape = RoundedCornerShape(12.dp)) {
                    Text("View ${room.name}", textAlign = TextAlign.Center)
                }
            }
        } else {
            BoxWithConstraints {
                // Keep Join reachable above long rosters, but scroll the whole body on short displays.
                val pin = maxHeight >= 400.dp && LocalDensity.current.fontScale < 1.4f && room.call.error == null
                Column(if (pin) Modifier else Modifier.verticalScroll(rememberScrollState())) {
                    val scroll = if (pin) Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()) else Modifier
                    Column(scroll.padding(horizontal = 16.dp, vertical = 12.dp)) {
                        if (room.faces.isEmpty()) Text("No one here yet.", color = Dusk.secondary)
                        else VoiceRoster(room.faces, onSelect, enabled = !room.joining)
                    }
                    HorizontalDivider(color = Dusk.rule)
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        room.call.error?.let { VoiceError(it) }
                        if (room.joined) {
                            Button(onOpenCall, Modifier.fillMaxWidth().heightIn(min = 48.dp), shape = RoundedCornerShape(12.dp)) {
                                Text("Open call")
                            }
                            TextButton(onLeave, Modifier.fillMaxWidth()) { Text("Leave voice", color = Dusk.danger) }
                        } else VoiceJoinControls(room, choice)
                    }
                }
            }
        }
    }
}

@Composable
internal fun VoiceError(message: String) {
    Text(message, Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        color = Dusk.danger, style = MaterialTheme.typography.bodyMedium)
}

@Composable
internal fun VoiceJoinControls(room: VoiceRoom, choice: JoinChoice) {
    val enabled = room.call.joiningChannel == null
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        if (room.canSpeak) {
            FlowRow(Modifier.fillMaxWidth().background(Dusk.navigation, RoundedCornerShape(12.dp)).padding(4.dp)
                .selectableGroup(), maxItemsInEachRow = if (LocalDensity.current.fontScale >= 1.4f) 1 else 2,
                horizontalArrangement = Arrangement.spacedBy(4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                for (off in listOf(true, false)) {
                    val selected = choice.muted == off
                    val ink = if (selected) Dusk.accent else Dusk.secondary
                    Row(Modifier.weight(1f).clip(RoundedCornerShape(8.dp))
                        .background(if (selected) Dusk.chat else Dusk.navigation)
                        .selectable(selected, enabled, Role.RadioButton) { choice.selectMuted(off) }
                        .heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally)) {
                        Icon(if (off) Icons.Default.MicOff else Icons.Default.Mic, null, tint = ink)
                        Text(if (off) "Muted" else "Mic on", color = ink, style = MaterialTheme.typography.labelLarge)
                    }
                }
            }
        } else Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally)) {
            Icon(Icons.Default.Headphones, null, tint = Dusk.secondary)
            Text("Listen only", color = Dusk.secondary)
        }
        Button(choice.join, Modifier.fillMaxWidth().heightIn(min = 48.dp), shape = RoundedCornerShape(12.dp),
            colors = ButtonDefaults.buttonColors(disabledContainerColor = Dusk.selected, disabledContentColor = Dusk.secondary),
            enabled = enabled && room.connected && room.canJoin) {
            if (room.joining) {
                CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                Spacer(Modifier.width(8.dp))
            }
            Text(when {
                room.joining -> "Joining…"
                room.call.channelId != null -> "Switch to ${room.name}"
                else -> "Join ${room.name}"
            }, textAlign = TextAlign.Center)
        }
    }
}
