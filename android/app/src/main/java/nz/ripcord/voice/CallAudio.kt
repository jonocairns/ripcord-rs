package nz.ripcord.voice

import android.app.Application
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioDeviceInfo.TYPE_BUILTIN_EARPIECE
import android.media.AudioDeviceInfo.TYPE_BUILTIN_SPEAKER
import android.media.AudioManager
import android.media.MediaRecorder
import android.os.PowerManager
import io.livekit.android.AudioOptions
import io.livekit.android.AudioType
import io.livekit.android.LiveKit
import io.livekit.android.LiveKitOverrides
import io.livekit.android.audio.AudioFocusHandler
import io.livekit.android.room.Room
import io.livekit.android.util.LoggingLevel
import livekit.org.webrtc.audio.JavaAudioDeviceModule

/** Keep the route across room replacements. Android owns any external device. */
internal class CallRoute(private val app: Application, private val changed: (Boolean?) -> Unit) : AudioDeviceCallback() {
    private val audio = app.getSystemService(AudioManager::class.java)
    private val power = app.getSystemService(PowerManager::class.java)
    private val proximity = if (power.isWakeLockLevelSupported(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK)) {
        power.newWakeLock(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK, "Ripcord:earpiece")
    } else null
    private val listener = AudioManager.OnCommunicationDeviceChangedListener { refresh() }
    private var active = false
    private var selected: Int? = null
    private var preferred = TYPE_BUILTIN_SPEAKER

    fun start() {
        active = true
        audio.mode = AudioManager.MODE_IN_COMMUNICATION
        audio.addOnCommunicationDeviceChangedListener(app.mainExecutor, listener)
        audio.registerAudioDeviceCallback(this, null)
        route()
    }

    override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>) = route()
    override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>) = route()

    private fun route() {
        if (!active) return
        val devices = audio.availableCommunicationDevices
        val target = devices.firstOrNull { it.type == preferred }
        if (target == null || devices.any { it.type != TYPE_BUILTIN_EARPIECE && it.type != TYPE_BUILTIN_SPEAKER }) {
            if (selected != null) audio.clearCommunicationDevice()
            selected = null
        } else if (target.id != selected && audio.setCommunicationDevice(target)) {
            selected = target.id
        }
        refresh()
    }

    private fun refresh(): Boolean? {
        if (!active) return null
        val current = audio.communicationDevice?.type
        val outputs = audio.availableCommunicationDevices.map { it.type }.toSet()
        val speaker = if (outputs == setOf(TYPE_BUILTIN_EARPIECE, TYPE_BUILTIN_SPEAKER)) {
            when (current) {
                TYPE_BUILTIN_EARPIECE -> false
                TYPE_BUILTIN_SPEAKER -> true
                else -> null
            }
        } else null
        proximity?.let {
            if (current == TYPE_BUILTIN_EARPIECE && !it.isHeld) it.acquire()
            if (current != TYPE_BUILTIN_EARPIECE && it.isHeld) it.release()
        }
        changed(speaker)
        return speaker
    }

    fun toggle(previous: Boolean): Boolean {
        if (previous != refresh()) return true
        preferred = if (previous) TYPE_BUILTIN_EARPIECE else TYPE_BUILTIN_SPEAKER
        route()
        return audio.availableCommunicationDevices.any { it.id == selected && it.type == preferred }
    }

    fun stop() {
        if (!active) return
        active = false
        audio.unregisterAudioDeviceCallback(this)
        audio.removeOnCommunicationDeviceChangedListener(listener)
        if (selected != null) audio.clearCommunicationDevice()
        selected = null
        preferred = TYPE_BUILTIN_SPEAKER
        if (proximity?.isHeld == true) proximity.release()
        audio.mode = AudioManager.MODE_NORMAL
    }
}

/** Own the recording gate separately from publications. WebRTC can replace a
 * sender without consulting us, including after a mute during a full reconnect. */
internal class CallMedia(app: Application, failed: (CallMedia) -> Unit) {
    private val device: JavaAudioDeviceModule
    val room: Room

    init {
        LiveKit.loggingLevel = LoggingLevel.OFF
        LiveKit.enableWebRTCLogging = false
        LiveKit.init(app)
        val audio = AudioType.CallAudioType()
        device = JavaAudioDeviceModule.builder(app)
            .setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
            .setAudioAttributes(audio.audioAttributes)
            .setAudioRecordErrorCallback(object : JavaAudioDeviceModule.AudioRecordErrorCallback {
                private fun fail() = app.mainExecutor.execute { failed(this@CallMedia) }
                override fun onWebRtcAudioRecordInitError(message: String?) = fail()
                override fun onWebRtcAudioRecordError(message: String?) = fail()
                override fun onWebRtcAudioRecordStartError(code: JavaAudioDeviceModule.AudioRecordStartErrorCode?, message: String?) = fail()
            }).createAudioDeviceModule()
        record(false)
        val options = AudioOptions(
            audioHandler = AudioFocusHandler(app).apply {
                focusMode = AudioManager.AUDIOFOCUS_GAIN_TRANSIENT
                audioAttributeUsageType = AudioAttributes.USAGE_VOICE_COMMUNICATION
            },
            audioOutputType = audio,
            audioDeviceModule = device,
            disableAudioPrewarming = true,
        )
        room = LiveKit.create(app, overrides = LiveKitOverrides(audioOptions = options))
    }

    fun record(enabled: Boolean) {
        // requestStopRecording() only releases prewarm ownership. With a native
        // sender, setAudioRecordEnabled(false) releases AudioRecord on its next
        // 10 ms read; zero the current buffer too. No SDP exchange on unmute.
        device.setMicrophoneMute(!enabled)
        device.setAudioRecordEnabled(enabled)
    }

    fun release() {
        record(false)
        try { room.release() } finally { device.release() }
    }
}
