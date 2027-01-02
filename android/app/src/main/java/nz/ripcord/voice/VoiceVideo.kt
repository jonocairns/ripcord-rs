package nz.ripcord.voice

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import io.livekit.android.room.track.VideoTrack

/**
 * Renders a LiveKit video track from [call]'s room. [fill] crops to cover
 * the bounds, otherwise the picture is fitted. [mirror] is for the front
 * camera's self-view only.
 */
@Composable
fun VoiceVideo(
    call: VoiceCall,
    track: VideoTrack,
    modifier: Modifier = Modifier,
    mirror: Boolean = false,
    fill: Boolean = false,
): Unit = TODO()
