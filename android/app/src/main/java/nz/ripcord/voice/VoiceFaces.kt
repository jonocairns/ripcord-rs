package nz.ripcord.voice

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import nz.ripcord.Dusk
import nz.ripcord.MemberAvatar
import nz.ripcord.MemberDirectory
import nz.ripcord.Session
import nz.ripcord.url
import uniffi.ripcord.VoiceMember

internal enum class Audio(val label: String, val icon: ImageVector?) {
    Quiet("", null), Speaking("Speaking", Icons.Default.GraphicEq),
    Muted("Muted", Icons.Default.MicOff), Deafened("Deafened", Icons.Default.HeadsetOff),
    ListenOnly("Listen only", Icons.Default.Headphones),
}

internal data class VoiceFace(
    val id: Long,
    val name: String,
    val profile: String = name,
    val image: String? = null,
    val mine: Boolean = false,
    val audio: Audio = Audio.Quiet,
    val mutedForMe: Boolean = false,
    val camera: Boolean = false,
    val screen: Boolean = false,
) {
    val title get() = if (mine) "$name (you)" else name
    val indicators get() = buildList {
        if (audio != Audio.Quiet) add(audio.label)
        if (mutedForMe) add("Muted for you")
        if (camera) add("Camera on")
        if (screen) add("Sharing screen")
    }
    val label get() = (listOf(title) + indicators).joinToString(", ")
}

// Only the active room has local media. Don't wait for the server to echo our controls.
internal fun Session.faces(directory: MemberDirectory, channelId: Long, seats: List<VoiceMember>,
                           me: Long, call: CallState): List<VoiceFace> {
    val active = call.takeIf { it.channelId == channelId }
    return seats.filter { it.channelId == channelId }.sortedBy { it.userId }.map { seat ->
        val id = seat.userId
        val local = active?.takeIf { id == me }
        val member = directory.byId[id]
        val name = directory.profileNames[id] ?: "User $id"
        VoiceFace(
            id, name, member?.name ?: name, member?.avatar?.let(::url), mine = id == me,
            audio = when {
                local?.deafened ?: seat.state.soundMuted -> Audio.Deafened
                local?.canSpeak == false -> Audio.ListenOnly
                local?.micMuted ?: seat.state.micMuted -> Audio.Muted
                active != null && id in active.speaking -> Audio.Speaking
                else -> Audio.Quiet
            },
            mutedForMe = id in call.mutedForMe,
            camera = local?.camera?.live ?: active?.videos?.contains(VoiceRules.Video(id, VoiceRules.Feed.CAMERA))
                ?: seat.state.webcamEnabled,
            screen = local?.let { it.screen.phase == ScreenState.Phase.LIVE }
                ?: active?.videos?.contains(VoiceRules.Video(id, VoiceRules.Feed.SCREEN)) ?: seat.state.sharingScreen,
        )
    }
}

@Composable
fun VoiceSeats(session: Session, directory: MemberDirectory, channelId: Long,
               onSeat: (userId: Long) -> Unit, modifier: Modifier = Modifier) {
    val state by session.state.collectAsStateWithLifecycle()
    if (state.voice.none { it.channelId == channelId }) return
    val call by session.voice.call.collectAsStateWithLifecycle()
    VoiceRoster(session.faces(directory, channelId, state.voice, state.me.id, call), onSeat,
        modifier.padding(start = 48.dp, end = 16.dp))
}

@Composable
internal fun VoiceRoster(faces: List<VoiceFace>, onSeat: (Long) -> Unit, modifier: Modifier = Modifier,
                         enabled: Boolean = true) {
    val large = LocalDensity.current.fontScale >= 1.4f
    Column(modifier) {
        for (face in faces) key(face.id) {
            val speaking = face.audio == Audio.Speaking
            Row(Modifier.fillMaxWidth().clickable(enabled, role = Role.Button) { onSeat(face.id) }
                .clearAndSetSemantics { contentDescription = face.label }
                .heightIn(min = 48.dp).padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                MemberAvatar(face.name, face.id, face.image,
                    Modifier.speakerRing(speaking, 2.dp).padding(4.dp), 28.dp)
                FlowRow(Modifier.weight(1f), maxItemsInEachRow = if (large) 1 else 2,
                    horizontalArrangement = Arrangement.spacedBy(8.dp), itemVerticalAlignment = Alignment.CenterVertically) {
                    Text(face.name, Modifier.weight(1f), color = if (speaking) Dusk.heading else Dusk.secondary,
                        fontWeight = if (speaking) FontWeight.Bold else FontWeight.Normal,
                        style = MaterialTheme.typography.bodyMedium, maxLines = if (large) Int.MAX_VALUE else 1,
                        overflow = TextOverflow.Ellipsis)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (!speaking) face.audio.icon?.let {
                            Icon(it, null, Modifier.size(20.dp), if (face.audio == Audio.ListenOnly) Dusk.secondary else Dusk.silenced)
                        }
                        if (face.mutedForMe) Icon(Icons.AutoMirrored.Filled.VolumeOff, null, Modifier.size(20.dp), Dusk.silenced)
                        if (face.camera) Icon(Icons.Default.Videocam, null, Modifier.size(20.dp), Dusk.liveScreen)
                        if (face.screen) Icon(Icons.Default.DesktopWindows, null, Modifier.size(20.dp), Dusk.liveScreen)
                    }
                }
            }
        }
    }
}

@Composable
private fun Modifier.speakerRing(speaking: Boolean, width: Dp) =
    if (speaking) border(width, Dusk.speaking, CircleShape) else this

@Composable
internal fun VoiceFaces(faces: List<VoiceFace>, watching: Boolean) {
    if (faces.isEmpty()) return
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val pair = !watching && faces.size <= 2
        val columns = minOf(faces.size, when {
            LocalDensity.current.fontScale >= 1.4f -> 1
            watching -> 3
            else -> 2
        })
        val target = when {
            watching -> 80.dp
            pair -> 136.dp
            maxWidth < 350.dp && faces.size > 4 -> 88.dp
            else -> 112.dp
        }
        val cell = with(LocalDensity.current) { (constraints.maxWidth / columns).toDp() }
        val diameter = minOf(target, cell - 24.dp).coerceAtLeast(48.dp)
        FlowRow(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(24.dp)) {
            for (face in faces) key(face.id) {
                Column(Modifier.width(cell).clearAndSetSemantics { contentDescription = face.label }
                    .padding(horizontal = 4.dp), horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    val speaking = face.audio == Audio.Speaking
                    Box {
                        MemberAvatar(face.name, face.id, face.image,
                            Modifier.speakerRing(speaking, 4.dp).padding(8.dp), diameter)
                        val side = maxOf(28.dp, diameter * 0.29f)
                        if (face.camera) Badge(Icons.Default.Videocam, Alignment.TopStart, side)
                        if (face.screen) Badge(Icons.Default.DesktopWindows, Alignment.TopEnd, side)
                        if (face.mutedForMe) Badge(Icons.AutoMirrored.Filled.VolumeOff, Alignment.BottomStart,
                            side, Dusk.silenced, Dusk.dangerSurface)
                        face.audio.icon?.let {
                            when (face.audio) {
                                Audio.Speaking -> Badge(it, Alignment.BottomEnd, side, Dusk.chat, Dusk.speaking)
                                Audio.ListenOnly -> Badge(it, Alignment.BottomEnd, side, Dusk.secondary)
                                else -> Badge(it, Alignment.BottomEnd, side, Dusk.silenced, Dusk.dangerSurface)
                            }
                        }
                    }
                    Text(face.title, color = Dusk.heading, textAlign = TextAlign.Center,
                        style = if (pair) MaterialTheme.typography.titleLarge else MaterialTheme.typography.titleMedium)
                    if (face.audio == Audio.ListenOnly) Text(face.audio.label, color = Dusk.secondary,
                        textAlign = TextAlign.Center, style = MaterialTheme.typography.labelLarge)
                }
            }
        }
    }
}

@Composable
private fun BoxScope.Badge(icon: ImageVector, position: Alignment, side: Dp,
                           ink: Color = Dusk.liveScreen, fill: Color = Dusk.controlHighlight) {
    Icon(icon, null, Modifier.align(position).background(Dusk.chat, CircleShape).padding(2.dp)
        .size(side).background(fill, CircleShape).padding(side / 5), tint = ink)
}
