package nz.ripcord.voice

import android.app.Application
import android.app.KeyguardManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.PowerManager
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
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeout
import livekit.org.webrtc.Camera2Enumerator
import livekit.org.webrtc.CameraVideoCapturer
import livekit.org.webrtc.HardwareVideoEncoderFactory
import livekit.org.webrtc.VideoSink
import uniffi.ripcord.VoiceStep
import uniffi.ripcord.VoiceTrace

/** The SDK saves publications before removing them from the room. Stop must
 * silence both that saved publication and any late republish of the same
 * track, without touching a new capture of the same kind. */
internal class ShareGate<T : Any> {
    var track: T? = null
        private set
    private var mute: (() -> Unit)? = null

    fun claim(input: T) {
        check(track == null)
        track = input
    }

    fun published(input: T, mute: () -> Unit): Boolean {
        if (input !== track) {
            mute()
            return false
        }
        this.mute = mute
        return true
    }

    fun stop(): T? {
        val previous = track
        track = null
        mute?.invoke()
        mute = null
        return previous
    }
}

/** WebRTC only offers H.264 with a hardware encoder. Without one the server
 * rejects the track's other codecs and nothing is sent, so publish VP8. */
private val publishCodec: String by lazy {
    val h264 = HardwareVideoEncoderFactory(null, true, true).supportedCodecs.any { it.name.equals("H264", ignoreCase = true) }
    (if (h264) VideoCodec.H264 else VideoCodec.VP8).codecName
}

/** One explicit camera or projection action. LiveKit 2.32 republishes the
 * saved publication if unmuted, but publishVideoTrack never starts capture. */
internal class CallCapture(
    private val app: Application,
    private val scope: CoroutineScope,
    private val room: Room,
    private val source: Track.Source,
    private val changed: (CameraState, LocalVideoTrack?, ScreenState) -> Unit,
) {
    private val gate = ShareGate<LocalVideoTrack>()
    private val track get() = gate.track
    private var job: Job? = null
    private var action: VoiceTrace? = null
    private var lens: Boolean? = null
    private var screenOff: BroadcastReceiver? = null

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
        if (app.getSystemService(KeyguardManager::class.java).isKeyguardLocked ||
            !app.getSystemService(PowerManager::class.java).isInteractive) {
            trace?.record(VoiceStep.DENIED)
            changed(CameraState(), null, ScreenState(notice = "Unlock your phone to share your screen."))
            return
        }
        // Android ends a projection on lock only from 15 QPR1. Sharing again
        // after the screen turns off always takes fresh consent.
        screenOff = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) { if (screenOff === this) stop(interrupted = true) }
        }
        app.registerReceiver(screenOff, IntentFilter(Intent.ACTION_SCREEN_OFF), Context.RECEIVER_NOT_EXPORTED)
        changed(CameraState(), null, ScreenState(ScreenState.Phase.STARTING))
        start(trace) {
            val screen = room.localParticipant.createScreencastTrack(mediaProjectionPermissionResultData = consent) { ended ->
                app.mainExecutor.execute { if (track === ended) stop(interrupted = true) }
            }
            gate.claim(screen)
            screen.startForegroundService(CALL_NOTIFICATION, foreground.notification)
            screen
        }
    }

    fun published(publication: LocalTrackPublication) {
        val local = publication.track as? LocalVideoTrack ?: return
        val current = gate.published(local) { publication.muted = true }
        // A queued event can outlive stop(). LiveKit's unpublish looks up
        // the native track id, which is invalid once the track is disposed.
        if (!current && !local.rtcTrack.isDisposed) {
            room.localParticipant.unpublishTrack(local, stopOnUnpublish = false)
        }
    }

    private fun start(trace: VoiceTrace?, create: suspend () -> LocalVideoTrack?) {
        action = trace
        trace?.record(VoiceStep.ALLOWED)
        // Install the cancellation handle before running even a synchronous
        // failure (e.g. the requested lens doesn't exist).
        job = scope.launch(start = CoroutineStart.LAZY) {
            var publishing = false
            try {
                val local = create()
                ensureActive()
                if (local != null) {
                    if (track == null) gate.claim(local)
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
                    val options = VideoTrackPublishOptions(source = source, videoCodec = publishCodec, simulcast = false)
                    check(room.localParticipant.publishVideoTrack(local, options))
                    ensureActive()
                    room.localParticipant.getTrackPublication(source)?.let(::published)
                    trace?.record(VoiceStep.PUBLISHED)
                }
                if (source == Track.Source.CAMERA) changed(CameraState(lens, live = true), track, ScreenState())
                else changed(CameraState(), null, ScreenState(ScreenState.Phase.LIVE))
            } catch (e: Exception) {
                if (!isActive) return@launch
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
        job?.start()
    }

    fun stop(interrupted: Boolean = false, error: String? = null) {
        if (interrupted && job == null) return
        if (interrupted) action?.record(VoiceStep.INTERRUPTED)
        action = null
        job?.cancel()
        job = null
        lens = null
        screenOff?.let(app::unregisterReceiver)
        screenOff = null
        val local = gate.stop()
        if (source == Track.Source.SCREEN_SHARE && local != null) {
            changed(CameraState(), null, ScreenState(ScreenState.Phase.STOPPING))
        }
        if (local != null && !local.rtcTrack.isDisposed) {
            local.stop()
            room.localParticipant.unpublishTrack(local, stopOnUnpublish = false)
            local.dispose()
        }
        val notice = if (interrupted) "Screen sharing stopped. Start again to share." else error
        changed(CameraState(interrupted = interrupted, error = error), null, ScreenState(notice = notice))
    }
}
