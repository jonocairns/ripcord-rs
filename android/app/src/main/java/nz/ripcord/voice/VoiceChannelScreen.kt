package nz.ripcord.voice

import android.Manifest.permission.CAMERA
import android.app.Activity.RESULT_OK
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.media.projection.MediaProjectionManager
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import nz.ripcord.Dusk
import nz.ripcord.MemberDirectory
import nz.ripcord.PageHeader
import nz.ripcord.Session
import uniffi.ripcord.VoiceSource

@Composable
fun VoiceChannelScreen(session: Session, directory: MemberDirectory, channelId: Long, onBack: () -> Unit) {
    val room = session.voiceRoom(directory, channelId) ?: return
    val voice = session.voice
    val context = LocalContext.current
    var front by rememberSaveable { mutableStateOf(true) }
    val camera = rememberLauncherForActivityResult(RequestPermission()) { granted ->
        if (voice.call.value.channelId == channelId) {
            if (granted) voice.shareCamera(front)
            else Toast.makeText(context, "Allow camera access to share video.", Toast.LENGTH_LONG).show()
        }
    }
    val screen = rememberLauncherForActivityResult(StartActivityForResult()) { result ->
        if (result.resultCode == RESULT_OK && voice.call.value.channelId == channelId) {
            result.data?.let(voice::shareScreen)
        }
    }
    val watching = room.call.watching.takeIf { room.joined }
    var expanded by rememberSaveable(watching) { mutableStateOf(false) }
    val track by voice.watchedTrack.collectAsStateWithLifecycle()
    val preview by voice.cameraPreview.collectAsStateWithLifecycle()
    VoiceChannelContent(room, session.joinChoice(room), directory.directNames, expanded, { expanded = it }, onBack,
        onShareCamera = { useFront ->
            if (context.checkSelfPermission(CAMERA) == PERMISSION_GRANTED) voice.shareCamera(useFront)
            else {
                front = useFront
                camera.launch(CAMERA)
            }
        }, onShareScreen = {
            val manager = context.getSystemService(MediaProjectionManager::class.java)
            screen.launch(manager.createScreenCaptureIntent())
        }, onWatch = voice::watch, onStopWatching = voice::stopWatching,
        video = track?.let { { VoiceVideo(voice, it, Modifier.fillMaxSize()) } },
        preview = preview?.let { { VoiceVideo(voice, it, Modifier.fillMaxSize(), mirror = room.call.camera.front == true) } })
}

@Composable
internal fun VoiceChannelContent(
    room: VoiceRoom, choice: JoinChoice, names: Map<Long, String>, expanded: Boolean, onExpand: (Boolean) -> Unit,
    onBack: () -> Unit, onShareCamera: (Boolean) -> Unit, onShareScreen: () -> Unit,
    onWatch: (VoiceRules.Video) -> Unit, onStopWatching: () -> Unit,
    video: (@Composable () -> Unit)?, preview: (@Composable () -> Unit)?,
) {
    val call = room.call
    val watching = call.watching.takeIf { room.joined }
    fun title(source: VoiceRules.Video): String {
        val name = names[source.userId] ?: "User ${source.userId}"
        return if (source.feed == VoiceRules.Feed.CAMERA) "$name’s camera" else "$name’s screen"
    }
    val scroll = rememberScrollState()
    LaunchedEffect(watching) { if (watching != null) scroll.scrollTo(0) }
    if (expanded && watching != null) {
        ScreenSharePlayer(title(watching), video, onMinimise = { onExpand(false) }, onStop = onStopWatching)
        return
    }
    Column(Modifier.fillMaxSize().background(Dusk.chat)) {
        PageHeader(room.name, onBack)
        BoxWithConstraints(Modifier.fillMaxSize().padding(horizontal = 16.dp)) {
            val height = maxHeight
            val width = maxWidth
            Column(Modifier.fillMaxWidth().verticalScroll(scroll).heightIn(min = height).padding(vertical = 16.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp)) {
                if (!room.joined) {
                    VoiceJoinControls(room, choice)
                    Text("${room.faces.size} in this channel", Modifier.semantics { heading() },
                        color = Dusk.secondary, style = MaterialTheme.typography.titleSmall)
                } else {
                    if (watching != null) {
                        val info = call.watchedVideo
                        val ratio = if (info.width > 0 && info.height > 0) info.height.toFloat() / info.width else 9f / 16
                        val size = minOf(width * ratio, height - 96.dp).coerceAtLeast(96.dp)
                        val name = title(watching)
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(name, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium,
                                    color = Dusk.heading, maxLines = 2, overflow = TextOverflow.Ellipsis)
                                Text(if (info.frames > 0) "Live" else "Starting…", Modifier.background(Dusk.liveBadge, RoundedCornerShape(12.dp))
                                    .padding(horizontal = 8.dp, vertical = 4.dp), color = Dusk.liveScreen,
                                    style = MaterialTheme.typography.labelLarge)
                                IconButton(onStopWatching) { Icon(Icons.Default.Close, "Stop watching") }
                                IconButton({ onExpand(true) }) { Icon(Icons.Default.Fullscreen, "Expand $name") }
                            }
                            VideoStage(video, Modifier.fillMaxWidth().height(size)
                                .clickable(role = Role.Button, onClickLabel = "Expand") { onExpand(true) }
                                .clearAndSetSemantics {
                                    contentDescription = name
                                    stateDescription = if (info.frames > 0) "${info.width} by ${info.height}" else "Waiting for video"
                                })
                        }
                    }
                    val ready = room.connected && !call.reconnecting
                    if (VoiceSource.CAMERA in call.sources) CameraControls(call.camera, ready, onShareCamera, preview)
                    if (call.camera.interrupted) Text(if (VoiceSource.CAMERA in call.sources)
                        "Your camera stopped. Share it again to continue." else "Camera sharing is unavailable in this channel.")
                    call.camera.error?.let { VoiceError(it) }
                    if (VoiceSource.SCREEN_SHARE in call.sources && !call.screen.sharing) {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            ShareButton("Share screen", Icons.Default.DesktopWindows,
                                ready && call.screen.phase == ScreenState.Phase.IDLE, onShareScreen)
                            Text("Sharing the entire screen can show notifications and other apps. App audio stays off.",
                                color = Dusk.secondary, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    call.screen.notice?.let { Text(it, color = Dusk.body) }
                    for (source in call.videos) if (source != watching) {
                        val name = title(source)
                        Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Dusk.liveBadge)
                            .clickable(role = Role.Button) { onWatch(source) }
                            .clearAndSetSemantics { contentDescription = "Watch $name" }
                            .heightIn(min = 48.dp).padding(horizontal = 16.dp, vertical = 12.dp),
                            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            Icon(if (source.feed == VoiceRules.Feed.CAMERA) Icons.Default.Videocam else Icons.Default.DesktopWindows,
                                null, tint = Dusk.liveScreen)
                            FlowRow(Modifier.weight(1f), horizontalArrangement = Arrangement.SpaceBetween,
                                maxItemsInEachRow = if (LocalDensity.current.fontScale >= 1.4f) 1 else 2) {
                                Text(name, color = Dusk.liveScreen, style = MaterialTheme.typography.bodyMedium)
                                Text("Watch live", color = Dusk.liveScreen, style = MaterialTheme.typography.labelLarge)
                            }
                        }
                    }
                }
                call.error?.let { VoiceError(it) }
                // Centre short rosters without constraining taller ones to the remaining viewport.
                if (room.joined) Spacer(Modifier.weight(1f))
                VoiceFaces(room.faces, room.joined && (watching != null || call.camera.front != null))
                if (room.joined) Spacer(Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun ShareButton(label: String, icon: ImageVector, enabled: Boolean, onClick: () -> Unit) {
    FilledTonalButton(onClick, Modifier.fillMaxWidth().heightIn(min = 48.dp), enabled = enabled,
        shape = RoundedCornerShape(12.dp), colors = ButtonDefaults.filledTonalButtonColors(
            containerColor = Dusk.controlHighlight, contentColor = Dusk.heading)) {
        Icon(icon, null)
        Spacer(Modifier.width(8.dp))
        Text(label, style = MaterialTheme.typography.titleMedium)
    }
}

@Composable
private fun CameraControls(camera: CameraState, ready: Boolean, onShare: (Boolean) -> Unit,
                           preview: (@Composable () -> Unit)?) {
    val front = camera.front
    if (front == null) {
        var menu by remember { mutableStateOf(false) }
        Box {
            ShareButton("Share camera", Icons.Default.Videocam, ready && !camera.busy) { menu = true }
            DropdownMenu(menu, onDismissRequest = { menu = false }) {
                for (lens in listOf(true, false)) DropdownMenuItem(
                    text = { Text(if (lens) "Share front camera" else "Share rear camera") },
                    onClick = { menu = false; onShare(lens) }, enabled = ready && !camera.busy)
            }
        }
    } else {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            VideoStage(preview, Modifier.fillMaxWidth(0.36f).widthIn(max = 144.dp).aspectRatio(1.5f)
                .clip(RoundedCornerShape(8.dp)).clearAndSetSemantics { contentDescription = "Your camera preview" })
            Column(Modifier.weight(1f)) {
                Text(if (camera.live) "Live" else "Starting…", color = Dusk.liveScreen, style = MaterialTheme.typography.labelLarge)
                Text(if (front) "Front camera" else "Rear camera", color = Dusk.heading, style = MaterialTheme.typography.bodyMedium)
            }
            IconButton({ onShare(!front) }, enabled = ready && !camera.busy) { Icon(Icons.Default.Cameraswitch, "Flip camera") }
        }
    }
}
