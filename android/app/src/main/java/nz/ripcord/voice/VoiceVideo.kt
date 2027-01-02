package nz.ripcord.voice

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import io.livekit.android.renderer.TextureViewRenderer
import io.livekit.android.room.track.VideoTrack
import livekit.org.webrtc.RendererCommon.ScalingType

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
) {
    // A fitted renderer needs loose constraints to measure with the frame's
    // aspect ratio. A full-size texture lets WebRTC crop instead.
    Box(modifier, contentAlignment = Alignment.Center) {
        key(call, track) {
            AndroidView(
                modifier = if (fill) Modifier.fillMaxSize() else Modifier,
                factory = { context ->
                    TextureViewRenderer(context).also { renderer ->
                        if (call.attach(track, renderer)) track.addRenderer(renderer)
                    }
                },
                update = {
                    it.setMirror(mirror)
                    it.setScalingType(if (fill) ScalingType.SCALE_ASPECT_FILL else ScalingType.SCALE_ASPECT_FIT)
                },
                onRelease = {
                    track.removeRenderer(it)
                    it.release()
                },
            )
        }
    }
}
