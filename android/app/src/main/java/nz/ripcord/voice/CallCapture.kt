package nz.ripcord.voice

import android.app.Application
import android.content.Intent
import io.livekit.android.room.Room
import io.livekit.android.room.participant.VideoTrackPublishOptions
import io.livekit.android.room.track.CameraPosition
import io.livekit.android.room.track.LocalTrackPublication
import io.livekit.android.room.track.LocalVideoTrack
import io.livekit.android.room.track.LocalVideoTrackOptions
import io.livekit.android.room.track.Track
import io.livekit.android.room.track.VideoCaptureParameter
import io.livekit.android.room.track.VideoCodec
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeout
import livekit.org.webrtc.Camera2Enumerator
import livekit.org.webrtc.CameraVideoCapturer
import livekit.org.webrtc.VideoSink
import uniffi.ripcord.VoiceStep
import uniffi.ripcord.VoiceTrace

/** One explicit camera or projection action. LiveKit 2.32 republishes the
 * saved publication if unmuted, but publishVideoTrack never starts capture. */
internal class CallCapture(
    private val app: Application,
    private val scope: CoroutineScope,
    private val room: Room,
    private val source: Track.Source,
    private val changed: (CameraState, LocalVideoTrack?, ScreenState) -> Unit,
) {
    private var track: LocalVideoTrack? = null
    private var publication: LocalTrackPublication? = null
    private var job: Job? = null
    private var action: VoiceTrace? = null
    private var lens: Boolean? = null

    fun camera(front: Boolean, trace: VoiceTrace?) {
        val position = if (front) CameraPosition.FRONT else CameraPosition.BACK
        val previous = track
        lens = front
        changed(CameraState(front, live = previous != null, busy = true), previous, ScreenState())
        start(trace) {
            val cameras = Camera2Enumerator(app)
            val id = cameras.deviceNames.first { if (front) cameras.isFrontFacing(it) else cameras.isBackFacing(it) }
            if (previous != null) {
                val switched = CompletableDeferred<Boolean>()
                (previous.capturer as CameraVideoCapturer).switchCamera(object : CameraVideoCapturer.CameraSwitchHandler {
                    override fun onCameraSwitchDone(isFrontCamera: Boolean) { switched.complete(front == isFrontCamera) }
                    override fun onCameraSwitchError(error: String?) { switched.complete(false) }
                }, id)
                check(withTimeout(8000) { switched.await() })
                previous.options = previous.options.copy(position = position, deviceId = id)
                trace?.record(VoiceStep.APPLIED)
                null
            } else {
                val events = object : CameraVideoCapturer.CameraEventsHandler {
                    private fun interrupted() = app.mainExecutor.execute {
                        if (track?.capturer === capturer) stop(interrupted = true)
                    }
                    lateinit var capturer: CameraVideoCapturer
                    override fun onCameraError(error: String?) = interrupted()
                    override fun onCameraDisconnected() = interrupted()
                    override fun onCameraFreezed(error: String?) = interrupted()
                    override fun onCameraOpening(name: String?) = Unit
                    override fun onFirstFrameAvailable() = Unit
                    override fun onCameraClosed() = Unit
                }
                events.capturer = cameras.createCapturer(id, events)
                room.localParticipant.createVideoTrack(
                    capturer = events.capturer,
                    options = LocalVideoTrackOptions(deviceId = id, position = position,
                        captureParams = VideoCaptureParameter(1280, 720, 30)),
                )
            }
        }
    }

    fun screen(consent: Intent, foreground: CallForeground, trace: VoiceTrace?) {
        changed(CameraState(), null, ScreenState(ScreenState.Phase.STARTING))
        start(trace) {
            val screen = room.localParticipant.createScreencastTrack(mediaProjectionPermissionResultData = consent) { ended ->
                app.mainExecutor.execute { if (track === ended) stop(interrupted = true) }
            }
            track = screen
            screen.startForegroundService(CALL_NOTIFICATION, foreground.notification)
            screen
        }
    }

    private fun start(trace: VoiceTrace?, create: suspend () -> LocalVideoTrack?) {
        action = trace
        trace?.record(VoiceStep.ALLOWED)
        job = scope.launch {
            var publishing = false
            try {
                val local = create()
                if (local != null) {
                    track = local
                    val first = CompletableDeferred<Unit>()
                    val sink = VideoSink { first.complete(Unit) }
                    local.addRenderer(sink)
                    try {
                        local.startCapture()
                        withTimeout(8000) { first.await() }
                    } finally {
                        local.removeRenderer(sink)
                    }
                    trace?.record(VoiceStep.CAPTURED)
                    publishing = true
                    val options = VideoTrackPublishOptions(source = source, videoCodec = VideoCodec.H264.codecName, simulcast = false)
                    check(room.localParticipant.publishVideoTrack(local, options))
                    publication = room.localParticipant.getTrackPublication(source)
                    trace?.record(VoiceStep.PUBLISHED)
                }
                if (source == Track.Source.CAMERA) changed(CameraState(lens, live = true), track, ScreenState())
                else changed(CameraState(), null, ScreenState(ScreenState.Phase.LIVE))
            } catch (e: Exception) {
                if (action !== trace || job?.isCancelled == true) return@launch
                trace?.record(when {
                    publishing -> VoiceStep.PUBLISH_FAILED
                    e is TimeoutCancellationException -> VoiceStep.CAPTURE_TIMEOUT
                    else -> VoiceStep.CAPTURE_FAILED
                })
                stop(error = when {
                    source == Track.Source.SCREEN_SHARE -> "Couldn’t share your screen. Try again."
                    publishing -> "Couldn’t share video. Try again."
                    else -> "Couldn’t use that camera. Try another one."
                })
            }
        }
    }

    fun stop(interrupted: Boolean = false, error: String? = null) {
        if (interrupted && job == null) return
        if (interrupted) action?.record(VoiceStep.INTERRUPTED)
        action = null
        job?.cancel()
        job = null
        lens = null
        val local = track
        track = null
        if (source == Track.Source.SCREEN_SHARE && local != null) {
            changed(CameraState(), null, ScreenState(ScreenState.Phase.STOPPING))
        }
        if (local != null && !local.rtcTrack.isDisposed) {
            // Keep the original publication: it disappears from the room map
            // before the SDK decides which tracks to republish.
            publication?.muted = true
            local.stop()
            room.localParticipant.unpublishTrack(local, stopOnUnpublish = false)
            local.dispose()
        }
        publication = null
        val notice = if (interrupted) "Screen sharing stopped. Start again to share." else error
        changed(CameraState(interrupted = interrupted, error = error), null, ScreenState(notice = notice))
    }
}
