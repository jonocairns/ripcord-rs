package nz.ripcord.voice

import android.Manifest.permission.RECORD_AUDIO
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import nz.ripcord.Dusk
import nz.ripcord.Session

@Composable
fun VoiceBar(session: Session, onOpen: (channelId: Long) -> Unit, modifier: Modifier = Modifier) {
    val voice = session.voice
    val call by voice.call.collectAsStateWithLifecycle()
    val id = call.channelId ?: return
    val state by session.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    key(id) {
        val mic = rememberLauncherForActivityResult(RequestPermission()) { granted ->
            val current = voice.call.value
            if (current.channelId == id && current.canSpeak && current.micMuted) {
                if (granted) voice.toggleMute()
                else Toast.makeText(context, "Allow microphone access to unmute.", Toast.LENGTH_LONG).show()
            }
        }
        VoiceBarContent(state.channels.find { it.id == id }?.name ?: "Voice call", call,
            onOpen = { onOpen(id) }, onMute = {
                if (call.micMuted && !voice.micPermissionGranted()) mic.launch(RECORD_AUDIO)
                else voice.toggleMute()
            }, onDeafen = voice::toggleDeafen, onSpeaker = voice::toggleSpeaker, onLeave = voice::leave,
            onStopCamera = voice::stopCamera, onStopScreen = voice::stopScreen, modifier = modifier)
    }
}

@Composable
internal fun VoiceBarContent(
    name: String, call: CallState, onOpen: () -> Unit, onMute: () -> Unit, onDeafen: () -> Unit,
    onSpeaker: () -> Unit, onLeave: () -> Unit, onStopCamera: () -> Unit, onStopScreen: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier.fillMaxWidth().background(Dusk.navigation)) {
        if (call.screen.sharing) {
            val label = if (call.screen.phase == ScreenState.Phase.LIVE) "Screen live" else "Starting share…"
            Row(Modifier.fillMaxWidth().background(Dusk.liveBadge).clickable(role = Role.Button, onClick = onStopScreen)
                .clearAndSetSemantics { contentDescription = "$label. Stop sharing" }
                .heightIn(min = 48.dp).padding(horizontal = 16.dp, vertical = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Default.DesktopWindows, null, tint = Dusk.liveScreen)
                Text(label, Modifier.weight(1f), color = Dusk.liveScreen, style = MaterialTheme.typography.titleMedium)
                Icon(Icons.Default.Stop, null, tint = Dusk.liveScreen)
                Text("Stop", color = Dusk.liveScreen, style = MaterialTheme.typography.titleMedium)
            }
        }
        Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 4.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically) {
            val status = when {
                call.reconnecting -> "Reconnecting"
                call.deafened -> "Deafened"
                !call.canSpeak -> "Listen only"
                call.micMuted -> "Muted"
                else -> "Mic on"
            }
            BoxWithConstraints(Modifier.weight(1f).heightIn(min = 48.dp)
                .clickable(role = Role.Button, onClickLabel = "Open call", onClick = onOpen)
                .clearAndSetSemantics { contentDescription = "$name, $status" }.padding(horizontal = 8.dp),
                contentAlignment = Alignment.CenterStart) {
                val ink = if (call.reconnecting) Dusk.away else Dusk.online
                val roomForText = maxWidth >= (if (call.reconnecting) 88.dp else 64.dp) * LocalDensity.current.fontScale
                val showIcon = !roomForText || maxWidth > 140.dp * LocalDensity.current.fontScale
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (showIcon) {
                        Icon(when {
                            call.reconnecting -> Icons.Default.Sync
                            !call.canSpeak -> Icons.Default.Headphones
                            else -> Icons.Default.GraphicEq
                        }, null, tint = ink)
                    }
                    if (roomForText) Column {
                        Text(name, color = ink, style = MaterialTheme.typography.labelLarge,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(status, color = Dusk.body, style = MaterialTheme.typography.bodySmall)
                    }
                }
            }
            if (call.camera.front != null) Control(Icons.Default.Videocam, "Stop sharing camera",
                onStopCamera, Dusk.liveScreen, Dusk.liveBadge)
            call.speakerOn?.let { on ->
                if (on) Control(Icons.AutoMirrored.Filled.VolumeUp, "Switch to earpiece", onSpeaker, Dusk.onAccent, Dusk.accent)
                else Control(Icons.Default.Phone, "Switch to speaker", onSpeaker)
            }
            if (call.canSpeak) {
                if (call.micMuted) Control(Icons.Default.MicOff, "Unmute", onMute, Dusk.silenced, Dusk.dangerSurface)
                else Control(Icons.Default.Mic, "Mute", onMute)
            }
            if (call.deafened) Control(Icons.Default.HeadsetOff, "Undeafen", onDeafen, Dusk.silenced, Dusk.dangerSurface)
            else Control(Icons.Default.Headphones, "Deafen", onDeafen)
            Control(Icons.Default.CallEnd, "Leave voice", onLeave, Dusk.onDangerFill, Dusk.dangerFill)
        }
    }
}

@Composable
private fun Control(icon: ImageVector, label: String, action: () -> Unit,
                    ink: Color = Dusk.body, fill: Color = Dusk.controlHighlight) {
    IconButton(action, Modifier.size(48.dp)) {
        Icon(icon, label, Modifier.size(40.dp).background(fill, CircleShape).padding(8.dp), tint = ink)
    }
}
