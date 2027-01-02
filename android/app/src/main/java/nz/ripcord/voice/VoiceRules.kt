package nz.ripcord.voice

import uniffi.ripcord.VoiceSource

/**
 * The voice decisions that are the app's own, kept apart from LiveKit so
 * they can be tested without a call. Mirrors ios/Ripcord/VoiceRules.swift.
 */
object VoiceRules {
    /** What a remote publication carries, as far as subscribing goes. */
    enum class Feed { MICROPHONE, SCREEN, SCREEN_AUDIO, CAMERA, OTHER }

    data class Video(val userId: Long, val feed: Feed)

    /**
     * The subscription and the server's video poll can arrive in either
     * order. Only an explicit watch, not a track replacement, starts a cue.
     */
    class PendingWatch {
        var publisher: Long? = null

        fun confirm(subscribed: Boolean, sharing: Boolean): Long? {
            if (!subscribed || !sharing) return null
            return publisher.also { publisher = null }
        }
    }

    /**
     * Whether the token lets the user publish their microphone. There is no
     * global Speak permission: the server leaves the microphone out of the
     * token's sources for listen-only users.
     */
    fun canSpeak(sources: List<VoiceSource>): Boolean = VoiceSource.MICROPHONE in sources

    /** Whether the microphone sends: deafening and listen-only both stop it. */
    fun micMuted(intent: Boolean, deafened: Boolean, canSpeak: Boolean): Boolean =
        intent || deafened || !canSpeak

    /**
     * Keep audio subscribed while deafened so undeafening doesn't have to
     * negotiate new receivers. A muted screen is not a live share.
     */
    fun subscribe(feed: Feed, userId: Long, watching: Video?, muted: Boolean): Boolean = when (feed) {
        Feed.MICROPHONE -> true
        Feed.SCREEN, Feed.CAMERA -> watching == Video(userId, feed) && !muted
        Feed.SCREEN_AUDIO -> watching == Video(userId, Feed.SCREEN)
        Feed.OTHER -> false
    }

    /** The Ripcord user behind a LiveKit identity, `user-<id>`. */
    fun userId(identity: String?): Long? =
        identity?.takeIf { it.startsWith("user-") }?.drop(5)?.toLongOrNull()
}

internal enum class MicAction { STOP, WAIT, RESUME, PUBLISH }

/** The saved sender disappears from the room during full reconnect. A mute
 * must close input even in that gap and again if a late sender arrives. */
internal fun CallState.microphone(connected: Boolean, published: Boolean, publishPending: Boolean): MicAction = when {
    micMuted -> MicAction.STOP
    published -> MicAction.RESUME
    !connected || publishPending -> MicAction.WAIT
    else -> MicAction.PUBLISH
}

/** A snapshot can be empty on a new socket before restore. Once we've seen
 * our seat on this generation, its disappearance is a removal, not a retry. */
internal class VoiceSeat(var requested: ULong) {
    private var seated: ULong? = null

    fun removed(generation: ULong, present: Boolean): Boolean {
        if (present) seated = generation
        return !present && seated == generation
    }

    fun needsRestore(generation: ULong, roomMissing: Boolean, revoked: Boolean, republishExpired: Boolean): Boolean =
        requested != generation || roomMissing || revoked || republishExpired

    fun keepRoom(restored: Boolean, current: List<VoiceSource>, next: List<VoiceSource>, republishExpired: Boolean): Boolean =
        restored && next.containsAll(current) && !republishExpired
}
