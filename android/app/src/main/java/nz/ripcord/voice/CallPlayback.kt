package nz.ripcord.voice

import android.os.SystemClock.elapsedRealtime
import io.livekit.android.room.Room
import io.livekit.android.room.track.RemoteAudioTrack
import io.livekit.android.room.track.RemoteTrackPublication
import io.livekit.android.room.track.Track
import io.livekit.android.room.track.VideoTrack
import livekit.org.webrtc.AudioTrackSink
import livekit.org.webrtc.VideoSink
import nz.ripcord.voice.VoiceRules.Feed
import nz.ripcord.voice.VoiceRules.Video
import uniffi.ripcord.VoiceStep
import uniffi.ripcord.VoiceTrace
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicReference

private val Track.Source.feed: Feed get() = when (this) {
    Track.Source.MICROPHONE -> Feed.MICROPHONE
    Track.Source.CAMERA -> Feed.CAMERA
    Track.Source.SCREEN_SHARE -> Feed.SCREEN
    Track.Source.SCREEN_SHARE_AUDIO -> Feed.SCREEN_AUDIO
    Track.Source.UNKNOWN -> Feed.OTHER
}

private class Meter(val user: Long) {
    @Volatile var heard = -1000L
    @Volatile var decoded = -1L
    @Volatile var packets = 0L
    var baseline: Pair<Long, Long>? = null
    val sink = AudioTrackSink { data, bits, _, _, frames, _ ->
        if (frames > 0 && bits == 16) {
            decoded = elapsedRealtime()
            val pcm = data.duplicate().order(ByteOrder.nativeOrder())
            while (pcm.remaining() >= 2) {
                if (pcm.short.toInt() !in -327..327) {
                    heard = decoded
                    break
                }
            }
        }
    }

    // A decoder can synthesize silence. Require fresh RTP and PCM from the same mic.
    fun received(track: RemoteAudioTrack, now: Long): Boolean {
        track.getRTCStats { report ->
            val inbound = report.statsMap.values.firstOrNull { it.type == "inbound-rtp" }
            (inbound?.members?.get("packetsReceived") as? Number)?.let { packets = it.toLong() }
        }
        val start = baseline
        if (start == null || packets < start.first) baseline = packets to now
        return start != null && packets > start.first && decoded > start.second
    }
}

private class PlaybackProbe(val trace: VoiceTrace?) {
    private var subscribed = false
    private var timeout = false
    private var deadline: Long? = null
    val start = elapsedRealtime()
    var finished = false
        private set

    fun subscribed() {
        if (!subscribed) trace?.record(VoiceStep.SUBSCRIBED)
        subscribed = true
    }

    fun check(expected: Boolean, received: Boolean, video: Boolean, output: Boolean = true) {
        if (finished) return
        if (!expected) {
            deadline = null
            return
        }
        val now = elapsedRealtime()
        if (deadline == null) deadline = now + 10000
        if (received && output) {
            trace?.record(if (video) VoiceStep.FIRST_VIDEO else VoiceStep.FIRST_AUDIO)
            if (!video) trace?.record(VoiceStep.PLAYING)
            finished = true
        } else if (!timeout && now >= deadline!!) {
            trace?.record(when {
                !subscribed -> VoiceStep.SUBSCRIBE_FAILED
                !output -> VoiceStep.OUTPUT_UNAVAILABLE
                video -> VoiceStep.NO_VIDEO
                else -> VoiceStep.NO_AUDIO
            })
            timeout = true
        }
    }
}

internal class CallPlayback(private val room: Room) {
    private val meters = mutableMapOf<RemoteAudioTrack, Meter>()
    private var audio = PlaybackProbe(null)
    private var video = PlaybackProbe(null)
    private var watchedPublication: RemoteTrackPublication? = null
    private var frames = AtomicReference(WatchedVideo())
    private var sink: VideoSink? = null
    private var missingSince: Long? = null
    var watched: VideoTrack? = null
        private set
    val trace: VoiceTrace? get() = video.trace

    fun connected(trace: VoiceTrace?) {
        audio = PlaybackProbe(trace)
        meters.values.forEach { it.baseline = null }
        watch(trace)
    }

    fun watch(trace: VoiceTrace?) {
        video = PlaybackProbe(trace)
        missingSince = null
        watchedPublication = null
        count(null)
    }

    private fun count(next: VideoTrack?) {
        if (watched === next) return
        sink?.let { watched?.removeRenderer(it) }
        val counter = AtomicReference(WatchedVideo())
        frames = counter
        watched = next
        sink = VideoSink { frame ->
            counter.set(WatchedVideo(frame.rotatedWidth, frame.rotatedHeight, counter.get().frames + 1))
        }.also { next?.addRenderer(it) }
    }

    fun close() {
        count(null)
        meters.forEach { (track, meter) -> track.removeSink(meter.sink) }
        meters.clear()
    }

    fun subscriptionFailed(publication: RemoteTrackPublication) {
        if (!publication.isDesired) return
        val trace = if (publication.source == Track.Source.MICROPHONE) audio.trace else video.trace
        trace?.record(VoiceStep.SUBSCRIBE_FAILED)
        trace?.retry()
        publication.setSubscribed(false)
    }

    fun sync(state: CallState): CallState {
        val publications = room.remoteParticipants.values.flatMap { person ->
            val id = VoiceRules.userId(person.identity?.value) ?: return@flatMap emptyList()
            person.trackPublications.values.filterIsInstance<RemoteTrackPublication>().map { it to id }
        }
        val live = publications.mapNotNull { (pub, id) ->
            val feed = pub.source.feed
            if (!pub.muted && (feed == Feed.CAMERA || feed == Feed.SCREEN)) Video(id, feed) else null
        }.distinct().sortedWith(compareBy({ it.userId }, { it.feed != Feed.SCREEN }))
        val watching = state.watching?.takeIf { it in live }
        val ended = watching == null && publications.any { (pub, _) -> pub === watchedPublication && pub.muted }
        val active = mutableSetOf<RemoteAudioTrack>()
        var next: VideoTrack? = null
        for ((pub, id) in publications) {
            val feed = pub.source.feed
            val want = VoiceRules.subscribe(feed, id, watching, pub.muted)
            val isVideo = feed == Feed.SCREEN || feed == Feed.CAMERA
            // Keep negotiated video receivers. Re-subscribing to the same SID
            // can report success without delivering frames.
            if (isVideo && pub.subscribed) pub.setEnabled(want)
            else if (pub.isDesired != want) pub.setSubscribed(want)
            if (!want) continue
            if (isVideo) watchedPublication = pub
            val track = pub.track ?: continue
            if (feed == Feed.MICROPHONE && track is RemoteAudioTrack) {
                audio.subscribed()
                active.add(track)
                if (track !in meters) {
                    meters[track] = Meter(id).also { track.addSink(it.sink) }
                    if (id in state.mutedForMe) track.setVolume(0.0)
                }
            } else if (isVideo && track is VideoTrack) {
                video.subscribed()
                next = track
            }
        }
        for (track in meters.keys - active) track.removeSink(meters.remove(track)!!.sink)
        count(next)
        return state.copy(videos = live, watching = if (ended) null else state.watching, watchedVideo = frames.get())
    }

    fun mute(user: Long, muted: Boolean) {
        meters.forEach { (track, meter) -> if (meter.user == user) track.setVolume(if (muted) 0.0 else 1.0) }
    }

    fun expired(state: CallState, recovering: Boolean): Boolean {
        if (state.watching == null || state.watching in state.videos || recovering) missingSince = null
        else if (missingSince == null) missingSince = elapsedRealtime()
        return missingSince?.let { elapsedRealtime() - it >= 45000 } == true
    }

    fun tick(state: CallState, me: Long, output: Boolean): CallState {
        val now = elapsedRealtime()
        val speaking = mutableSetOf<Long>()
        if (state.deafened) {
            room.remoteParticipants.values.filter { it.isSpeaking }.mapNotNullTo(speaking) { VoiceRules.userId(it.identity?.value) }
        } else {
            meters.values.filter { now - it.heard <= 500 }.mapTo(speaking) { it.user }
        }
        if (!state.micMuted && room.localParticipant.isSpeaking) speaking.add(me)
        if (!audio.finished) {
            val expected = if (state.deafened || room.state != Room.State.CONNECTED) emptyList() else
                room.remoteParticipants.values.flatMap { person -> person.trackPublications.values.filter {
                    it.source == Track.Source.MICROPHONE && !it.muted
                } }
            var received = false
            meters.forEach { (track, meter) ->
                if (expected.none { it.track === track }) meter.baseline = null
                else if (meter.received(track, now)) received = true
            }
            audio.check(expected.isNotEmpty(), received, video = false, output)
        }
        val snapshot = frames.get()
        video.check(state.watching != null, snapshot.frames > 0, video = true)
        return state.copy(speaking = speaking, watchedVideo = snapshot, publishing = room.localParticipant.trackPublications.isNotEmpty())
    }
}
