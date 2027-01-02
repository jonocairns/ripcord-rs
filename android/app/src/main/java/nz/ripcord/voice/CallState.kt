package nz.ripcord.voice

import uniffi.ripcord.VoiceSource

/** The decoded size and frame count of the watched share. */
data class WatchedVideo(val width: Int = 0, val height: Int = 0, val frames: Int = 0)

/** This device's camera in the call. */
data class CameraState(
    /** The lens being shared: true front, false rear, null when off. */
    val front: Boolean? = null,
    /** Published, with a preview to show. */
    val live: Boolean = false,
    val busy: Boolean = false,
    /** Stopped by the system, a reconnect or lost permission, not by the user. */
    val interrupted: Boolean = false,
    val error: String? = null,
)

/** This device's screen share. Consent is Android's own dialog, asked every time. */
data class ScreenState(val phase: Phase = Phase.IDLE, val notice: String? = null) {
    enum class Phase { IDLE, STARTING, LIVE, STOPPING }

    val sharing: Boolean get() = phase == Phase.STARTING || phase == Phase.LIVE
}

/** Everything the UI shows about this device's call. */
data class CallState(
    /** The channel the call is in, once LiveKit connected. */
    val channelId: Long? = null,
    /** The channel being joined. */
    val joiningChannel: Long? = null,
    /** Shown only after the reconnect has lasted long enough to matter. */
    val reconnecting: Boolean = false,
    /** What the token lets this user publish. */
    val sources: List<VoiceSource> = emptyList(),
    /** Whether the user muted, apart from deafening. */
    val muteIntent: Boolean = false,
    val deafened: Boolean = false,
    /** Null when there is no choice between the built-in speaker and earpiece to offer. */
    val speakerOn: Boolean? = null,
    val speaking: Set<Long> = emptySet(),
    /** Only affects playout on this device, never the server seat. */
    val mutedForMe: Set<Long> = emptySet(),
    /** One person can publish both a camera and a screen. */
    val videos: List<VoiceRules.Video> = emptyList(),
    val watching: VoiceRules.Video? = null,
    val watchedVideo: WatchedVideo = WatchedVideo(),
    /** Whether the room holds any track of ours. */
    val publishing: Boolean = false,
    val camera: CameraState = CameraState(),
    val screen: ScreenState = ScreenState(),
    val error: String? = null,
) {
    val canSpeak: Boolean get() = VoiceRules.canSpeak(sources)

    /** Whether the microphone sends nothing. */
    val micMuted: Boolean get() = VoiceRules.micMuted(muteIntent, deafened, canSpeak)
}
