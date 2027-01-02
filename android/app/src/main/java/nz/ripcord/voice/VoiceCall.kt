package nz.ripcord.voice

import android.app.Application
import android.content.Intent
import io.livekit.android.room.track.VideoTrack
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import uniffi.ripcord.Client
import uniffi.ripcord.ClientState
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.Sound

/**
 * The voice call: the seat on the Ripcord server and the LiveKit room that
 * carries its media. The Android counterpart of ios/Ripcord/VoiceModel.swift.
 *
 * One per signed-in session, as `session.voice`. Call every method on the
 * main thread. The public members below are the contract with the call UI
 * and the other Android coordinators; change them only with the media
 * coordinator.
 */
class VoiceCall(
    private val app: Application,
    private val client: Client,
    private val serverUrl: String,
    private val state: StateFlow<ClientState>,
    private val status: StateFlow<ConnectionStatus>,
    private val scope: CoroutineScope,
    private val playSound: (Sound) -> Unit,
) {
    private val _call = MutableStateFlow(CallState())
    private val _channelId = MutableStateFlow<Long?>(null)
    private val _joiningChannel = MutableStateFlow<Long?>(null)
    private val _watchedTrack = MutableStateFlow<VideoTrack?>(null)
    private val _cameraPreview = MutableStateFlow<VideoTrack?>(null)

    val call: StateFlow<CallState> = _call

    /** This device's call only. A seat another device holds never shows here. */
    val channelId: StateFlow<Long?> = _channelId
    val joiningChannel: StateFlow<Long?> = _joiningChannel

    /** The watched camera or screen, and this device's camera preview, for [VoiceVideo]. */
    val watchedTrack: StateFlow<VideoTrack?> = _watchedTrack
    val cameraPreview: StateFlow<VideoTrack?> = _cameraPreview

    /**
     * Takes a seat in [channelId] and connects its media, leaving any other
     * call first. Call it only from a visible screen: the foreground service
     * that keeps the call alive must start while the app is in view.
     */
    fun join(channelId: Long, muted: Boolean): Unit = TODO()

    /** Ends the call: the media stops first, then the seat. Also cancels a join in flight. */
    fun leave(): Unit = TODO()

    /**
     * Mutes or unmutes. Unmuting while deafened undeafens too. The caller
     * asks for RECORD_AUDIO before the first unmute; see [micPermissionGranted].
     */
    fun toggleMute(): Unit = TODO()

    /** Deafening stops all incoming audio and the microphone. */
    fun toggleDeafen(): Unit = TODO()

    fun toggleSpeaker(): Unit = TODO()

    fun toggleMuteForMe(userId: Long): Unit = TODO()

    /** The caller asks for CAMERA first. */
    fun shareCamera(front: Boolean): Unit = TODO()

    fun stopCamera(): Unit = TODO()

    /** [consent] is the result data of Android's screen capture dialog, used once. */
    fun shareScreen(consent: Intent): Unit = TODO()

    fun stopScreen(): Unit = TODO()

    fun watch(video: VoiceRules.Video): Unit = TODO()

    fun stopWatching(): Unit = TODO()

    fun clearError(): Unit = TODO()

    fun micPermissionGranted(): Boolean = TODO()

    /**
     * Leaves on sign-out, so others do not see the seat for its grace
     * period. Waits at most a second for the server, and retires this call.
     */
    suspend fun leaveForSignOut(): Unit = TODO()

    /**
     * Stops the media when the session ends or its credentials change. The
     * server frees the seat after its grace period. The call can be joined again.
     */
    fun close(): Unit = TODO()
}
