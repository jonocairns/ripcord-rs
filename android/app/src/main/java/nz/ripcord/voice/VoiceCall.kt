package nz.ripcord.voice

import android.Manifest
import android.app.Activity
import android.app.Application
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioManager
import android.os.Bundle
import android.os.SystemClock.elapsedRealtime
import io.livekit.android.ConnectOptions
import io.livekit.android.events.DisconnectReason
import io.livekit.android.events.RoomEvent
import io.livekit.android.events.collect
import io.livekit.android.renderer.TextureViewRenderer
import io.livekit.android.room.Room
import io.livekit.android.room.RoomException
import io.livekit.android.room.participant.ParticipantPermission
import io.livekit.android.room.track.LocalTrackPublication
import io.livekit.android.room.track.RemoteTrackPublication
import io.livekit.android.room.track.Track
import io.livekit.android.room.track.VideoTrack
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.ripcord.ChannelPermission
import uniffi.ripcord.Client
import uniffi.ripcord.ClientState
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.Permission
import uniffi.ripcord.RipcordException
import uniffi.ripcord.Sound
import uniffi.ripcord.VoiceJoinOutput
import uniffi.ripcord.VoiceOperation
import uniffi.ripcord.VoiceSource
import uniffi.ripcord.VoiceStep
import uniffi.ripcord.VoiceTrace
import uniffi.ripcord.signalOrigin
import java.io.IOException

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

    private var current: CallState
        get() = _call.value
        set(value) {
            _call.value = value
            _channelId.value = value.channelId
            _joiningChannel.value = value.joiningChannel
        }
    private val me = state.value.me.id
    private val audio = app.getSystemService(AudioManager::class.java)
    private val route = CallRoute(app) { current = current.copy(speakerOn = it) }
    // ProcessLifecycleOwner reports a stop 700 ms late and not at all after a
    // quick return, so the camera and a pending microphone follow the activity.
    private val activities = object : Application.ActivityLifecycleCallbacks {
        // Counted from the join. The activity that started the join is not
        // counted, so its stop still reads as the last one.
        var started = 0
        override fun onActivityStarted(activity: Activity) {
            started++
            foreground?.refresh()
        }
        override fun onActivityStopped(activity: Activity) {
            started = maxOf(0, started - 1)
            if (started == 0 && !activity.isChangingConfigurations) backgrounded()
        }
        override fun onActivityCreated(activity: Activity, saved: Bundle?) = Unit
        override fun onActivityResumed(activity: Activity) = Unit
        override fun onActivityPaused(activity: Activity) = Unit
        override fun onActivitySaveInstanceState(activity: Activity, out: Bundle) = Unit
        override fun onActivityDestroyed(activity: Activity) = Unit
    }
    /** Until this join first opens the microphone or settles muted. */
    private var micPending = false
    private var foreground: CallForeground? = null
    private var signingOut = false
    private var seat: VoiceSeat? = null
    private var removedDuringRestore: VoiceSeat? = null
    private var observing: Job? = null
    private var ticker: Job? = null
    private var releasing: Job? = null
    private var leaving: Job? = null
    private var restoring = false
    private var restoreTrace: VoiceTrace? = null
    private var reconnectTrace: VoiceTrace? = null
    private var outage: Long? = null
    private var media: CallMedia? = null
    private val room get() = media?.room
    private var events: Job? = null
    private var playback: CallPlayback? = null
    private val pendingWatch = VoiceRules.PendingWatch()
    private var camera: CallCapture? = null
    private var screen: CallCapture? = null
    private var mic: LocalTrackPublication? = null
    private var publishingMic: Job? = null
    private var republishDeadline: Long? = null
    private var reporting: Job? = null
    private var latestChange: VoiceTrace? = null

    internal fun channelName(channel: Long) = state.value.channels.firstOrNull { it.id == channel }?.name ?: "Voice"

    internal fun attach(track: VideoTrack, renderer: TextureViewRenderer): Boolean {
        if (track !== _watchedTrack.value && track !== _cameraPreview.value) return false
        val room = room ?: return false
        room.initVideoRenderer(renderer)
        return true
    }

    /**
     * Takes a seat in [channelId] and connects its media, leaving any other
     * call first. Call it only from a visible screen: the foreground service
     * that keeps the call alive must start while the app is in view.
     */
    fun join(channelId: Long, muted: Boolean) {
        if (signingOut || current.joiningChannel != null || current.channelId == channelId) return
        val deafened = current.channelId != null && muted && current.deafened
        close()
        val owner = VoiceSeat(client.generation())
        seat = owner
        val maySpeak = state.value.maySpeak(channelId)
        current = current.copy(joiningChannel = channelId, muteIntent = muted || !maySpeak || !micPermissionGranted(), deafened = deafened)
        val service = CallForeground(this, app, channelId, maySpeak)
        foreground = service
        micPending = true
        activities.started = 0
        app.registerActivityLifecycleCallbacks(activities)
        try {
            service.start()
        } catch (_: RuntimeException) {
            close()
            current = current.copy(error = "Couldn’t start the call. Try again with Ripcord open.")
            return
        }
        scope.launch {
            var trace: VoiceTrace? = null
            try {
                check(service.started.await())
                releasing?.join()
                if (seat !== owner) return@launch
                playSound(Sound.JOIN)
                trace = client.beginVoice(VoiceOperation.JOIN, channelId)
                owner.requested = client.generation()
                val grant = client.voiceJoin(channelId, current.muteIntent || deafened, deafened, trace)
                if (seat !== owner) {
                    trace?.record(VoiceStep.CANCELLED)
                    return@launch
                }
                route.start()
                connect(grant, trace)
                if (seat !== owner) return@launch
                observing = scope.launch(Dispatchers.Main) {
                    combine(state, status) { _, _ -> Unit }.collect { connectionChanged() }
                }
                ticker = scope.launch {
                    while (isActive) {
                        delay(250)
                        tick()
                    }
                }
            } catch (e: Exception) {
                if (seat === owner) end(message(e), cue = false)
                else trace?.record(VoiceStep.CANCELLED)
            }
        }
    }

    /** Ends the call: the media stops first, then the seat. Also cancels a join in flight. */
    fun leave() = end()

    private fun end(error: String? = null, cue: Boolean = true, releaseSeat: Boolean = true) {
        if (seat == null) return
        close()
        current = current.copy(error = error)
        val previous = releasing
        leaving = scope.launch {
            previous?.join()
            if (signingOut) return@launch
            if (cue) playSound(Sound.LEAVE)
            if (releaseSeat) runCatching { client.voiceLeave() }
        }
    }

    /**
     * Mutes or unmutes. Unmuting while deafened undeafens too. The caller
     * asks for RECORD_AUDIO before the first unmute; see [micPermissionGranted].
     */
    fun toggleMute() {
        if (current.channelId == null || !current.canSpeak) return
        val mute = !current.micMuted
        if (!mute && foreground?.enableMicrophone() != true) {
            current = current.copy(error = "Allow microphone access in Ripcord to unmute.")
            return
        }
        current = current.copy(muteIntent = mute, deafened = false)
        changedAudio(VoiceOperation.MUTE, mute)
        playSound(if (mute) Sound.MUTE else Sound.UNMUTE)
    }

    /** Deafening stops all incoming audio and the microphone. */
    fun toggleDeafen() {
        if (current.channelId == null) return
        current = current.copy(deafened = !current.deafened)
        changedAudio(VoiceOperation.DEAFEN, current.deafened)
        playSound(if (current.deafened) Sound.DEAFEN else Sound.UNDEAFEN)
    }

    fun toggleSpeaker() {
        val previous = current.speakerOn ?: return
        val failure = "Couldn’t switch audio output."
        if (!route.toggle(previous)) current = current.copy(error = failure)
        else if (current.error == failure) clearError()
    }

    fun toggleMuteForMe(userId: Long) {
        val id = current.channelId ?: return
        if (userId == me || state.value.voice.none { it.channelId == id && it.userId == userId }) return
        val muted = current.mutedForMe
        current = current.copy(mutedForMe = if (userId in muted) muted - userId else muted + userId)
        playback?.mute(userId, userId !in muted)
    }

    /** The caller asks for CAMERA first. */
    fun shareCamera(front: Boolean) {
        val id = current.channelId ?: return
        if (current.camera.busy || current.camera.front == front || recovering || !visible() ||
            VoiceSource.CAMERA !in current.sources || !client.hasChannelPermission(id, Permission.ENABLE_WEBCAM)) return
        val trace = client.beginVoice(VoiceOperation.CAMERA, id)
        if (app.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            trace?.record(VoiceStep.DENIED)
            camera?.stop(error = "Allow camera access in Settings to share video.")
        } else camera?.camera(front, trace)
    }

    fun stopCamera() { camera?.stop() }

    /** [consent] is the result data of Android's screen capture dialog, used once. */
    fun shareScreen(consent: Intent) {
        val id = current.channelId ?: return
        val service = foreground ?: return
        if (current.screen.phase != ScreenState.Phase.IDLE || recovering || VoiceSource.SCREEN_SHARE !in current.sources ||
            !client.hasChannelPermission(id, Permission.SHARE_SCREEN)) return
        screen?.screen(consent, service, client.beginVoice(VoiceOperation.SCREEN, id))
    }

    fun stopScreen() { screen?.stop() }

    fun watch(video: VoiceRules.Video) {
        if (video !in current.videos) return
        val operation = if (video.feed == VoiceRules.Feed.CAMERA) VoiceOperation.WATCH_CAMERA else VoiceOperation.WATCH_SCREEN
        playback?.watch(client.beginVoice(operation, current.channelId))
        pendingWatch.publisher = video.userId
        current = current.copy(watching = video)
        sync()
    }

    fun stopWatching() {
        if (current.watching == null) return
        pendingWatch.publisher = null
        current = current.copy(watching = null)
        playback?.watch(null)
        scope.launch { runCatching { client.voiceWatch(null, null) } }
        sync()
    }

    private fun sync() {
        val remote = playback ?: return
        current = remote.sync(current)
        _watchedTrack.value = remote.watched
        if (current.watching == null) pendingWatch.publisher = null
        confirmWatch()
    }

    private fun confirmWatch() {
        val watching = current.watching ?: return
        if (pendingWatch.publisher != watching.userId) return
        val camera = watching.feed == VoiceRules.Feed.CAMERA
        val sharing = state.value.voice.any {
            it.channelId == current.channelId && it.userId == watching.userId &&
                (if (camera) it.state.webcamEnabled else it.state.sharingScreen)
        }
        val id = pendingWatch.confirm(_watchedTrack.value != null, sharing) ?: return
        val trace = playback?.trace
        scope.launch {
            runCatching { if (camera) client.voiceWatchCamera(id, trace) else client.voiceWatch(id, trace) }
        }
    }

    fun clearError() { current = current.copy(error = null) }

    fun micPermissionGranted(): Boolean = app.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    /**
     * Leaves on sign-out, so others do not see the seat for its grace
     * period. Waits at most a second for the server, and retires this call.
     */
    suspend fun leaveForSignOut() {
        signingOut = true
        if (seat == null) return
        close()
        // close() already started disconnecting on IO. Release the seat in
        // parallel so a slow LiveKit shutdown cannot exhaust the deadline.
        withTimeoutOrNull(1000) {
            runCatching { client.voiceLeave() }
            releasing?.join()
        }
    }

    /**
     * Stops the media when the session ends or its credentials change. The
     * server frees the seat after its grace period. The call can be joined again.
     */
    fun close() {
        // A new join invalidates the previous leave, even if the new call
        // also ends before the old room finishes disconnecting.
        leaving?.cancel()
        seat = null
        removedDuringRestore = null
        restoring = false
        restoreTrace = null
        outage = null
        observing?.cancel()
        ticker?.cancel()
        pendingWatch.publisher = null
        app.unregisterActivityLifecycleCallbacks(activities)
        micPending = false
        dropMedia()
        route.stop()
        foreground?.stop()
        foreground = null
        current = CallState(mutedForMe = current.mutedForMe)
    }

    private fun dropMedia() {
        val old = media ?: return
        media = null
        old.record(false)
        old.room.setSpeakerMute(true)
        events?.cancel()
        publishingMic?.cancel()
        reporting?.cancel()
        latestChange = null
        mic = null
        republishDeadline = null
        reconnectTrace = null
        camera?.stop(interrupted = true)
        screen?.stop(interrupted = true)
        camera = null
        screen = null
        playback?.close()
        playback = null
        _watchedTrack.value = null
        _cameraPreview.value = null
        current = current.copy(speaking = emptySet(), videos = emptyList(), publishing = false, watchedVideo = WatchedVideo())
        releasing = scope.launch(NonCancellable + Dispatchers.IO) { old.release() }
    }

    private suspend fun connect(grant: VoiceJoinOutput, trace: VoiceTrace?) {
        val url = signalOrigin(serverUrl) ?: throw IOException()
        val next = CallMedia(app) { failed ->
            if (media === failed && !current.micMuted) microphoneFailed(VoiceStep.CAPTURE_FAILED)
        }
        media = next
        val room = next.room
        current = current.copy(sources = grant.sources)
        room.setSpeakerMute(current.deafened)
        playback = CallPlayback(room)
        camera = CallCapture(app, scope, room, Track.Source.CAMERA) { camera, preview, _ ->
            _cameraPreview.value = preview
            current = current.copy(camera = camera)
        }
        screen = CallCapture(app, scope, room, Track.Source.SCREEN_SHARE) { _, _, screen ->
            current = current.copy(screen = screen)
        }
        // connect() can return after signalling but before the ICE connection.
        val ready = CompletableDeferred<Unit>()
        events = scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                room.events.collect { event ->
                    if (media !== next) return@collect
                    if (event is RoomEvent.Connected) ready.complete(Unit)
                    if (event is RoomEvent.Disconnected && (!ready.isCompleted || current.channelId == null)) {
                        ready.completeExceptionally(IOException())
                        if (event.reason == DisconnectReason.PARTICIPANT_REMOVED || event.reason == DisconnectReason.DUPLICATE_IDENTITY) {
                            disconnected(event.reason)
                        }
                    } else if (current.channelId != null && ready.isCompleted) handleEvent(room, event)
                }
            } finally {
                ready.cancel()
            }
        }
        checkSeat(grant.channelId)
        if (media !== next) return
        try {
            withTimeout(30000) {
                room.connect(url, grant.token, ConnectOptions(autoSubscribe = false, singlePeerConnection = false))
                ready.await()
                if (room.state == Room.State.DISCONNECTED) throw IOException()
            }
        } catch (e: Exception) {
            if (media !== next) return
            trace?.record(if (e is TimeoutCancellationException) VoiceStep.TIMED_OUT else VoiceStep.CONNECT_FAILED)
            throw e
        }
        if (media !== next || !checkSeat(grant.channelId)) return
        current = current.copy(channelId = grant.channelId, joiningChannel = null)
        connected(trace)
    }

    private fun connected(trace: VoiceTrace?) {
        reconnectTrace = null
        trace?.record(VoiceStep.CONNECTED)
        playback?.connected(trace)
        sync()
        // The SDK drops permission events while it is not connected, and this
        // call drops them until the join completes, but the value stays current.
        val grant = room?.localParticipant?.permissions
        if (grant != null) permissionsChanged(grant)
        else {
            applyMicrophone()
            reportState()
            updateNotice()
        }
        if (current.micMuted) micPending = false
    }

    /** The app left the screen. A microphone the user has not yet seen open
     * must not open behind the lock screen; an established call is untouched. */
    private fun backgrounded() {
        camera?.stop(interrupted = true)
        if (!micPending || current.muteIntent) return
        micPending = false
        current = current.copy(muteIntent = true)
        applyMicrophone()
        reportState()
        updateNotice()
    }

    private fun handleEvent(room: Room, event: RoomEvent) {
        when (event) {
            is RoomEvent.Disconnected -> disconnected(event.reason)
            is RoomEvent.Reconnecting -> {
                camera?.stop(interrupted = true)
                screen?.stop(interrupted = true)
                reconnectTrace = client.beginVoice(VoiceOperation.RECONNECT, current.channelId)?.apply {
                    record(VoiceStep.DISCONNECTED)
                    retry()
                }
                connectionChanged()
            }
            is RoomEvent.Reconnected -> connected(reconnectTrace)
            is RoomEvent.ParticipantPermissionsChanged -> if (event.participant === room.localParticipant) {
                event.newPermissions?.let { permissionsChanged(it) }
            }
            is RoomEvent.TrackPublished -> {
                val publication = event.publication as? LocalTrackPublication
                when (publication?.source) {
                    Track.Source.MICROPHONE -> applyMicrophone()
                    Track.Source.CAMERA -> camera?.published(publication)
                    Track.Source.SCREEN_SHARE -> screen?.published(publication)
                    else -> Unit
                }
                sync()
            }
            is RoomEvent.TrackSubscriptionFailed -> {
                val pub = event.participant.trackPublications[event.sid] as? RemoteTrackPublication ?: return
                playback?.subscriptionFailed(pub)
                sync()
            }
            is RoomEvent.ParticipantConnected, is RoomEvent.ParticipantDisconnected,
            is RoomEvent.TrackUnpublished, is RoomEvent.TrackSubscribed, is RoomEvent.TrackUnsubscribed,
            is RoomEvent.TrackMuted, is RoomEvent.TrackUnmuted -> sync()
            else -> Unit
        }
    }

    private fun disconnected(reason: DisconnectReason) {
        val trace = reconnectTrace ?: client.beginVoice(VoiceOperation.RECONNECT, current.channelId ?: current.joiningChannel)
        when (reason) {
            DisconnectReason.PARTICIPANT_REMOVED -> {
                trace?.record(VoiceStep.REMOVED)
                removed()
            }
            DisconnectReason.DUPLICATE_IDENTITY -> {
                trace?.record(VoiceStep.REPLACED)
                end("Voice moved to another device.", releaseSeat = false)
            }
            else -> {
                trace?.record(if (reason == DisconnectReason.CONNECTION_TIMEOUT) VoiceStep.DISCONNECT_TIMEOUT else VoiceStep.DISCONNECTED)
                dropMedia()
                connectionChanged()
            }
        }
    }

    private fun permissionsChanged(grant: ParticipantPermission) {
        val allowed = grant.canPublishSources
        val sources = if (!grant.canPublish) emptyList() else buildList {
            if (allowed.isEmpty() || Track.Source.MICROPHONE in allowed) add(VoiceSource.MICROPHONE)
            if (allowed.isEmpty() || Track.Source.CAMERA in allowed) add(VoiceSource.CAMERA)
            if (allowed.isEmpty() || Track.Source.SCREEN_SHARE in allowed) add(VoiceSource.SCREEN_SHARE)
            if (allowed.isEmpty() || Track.Source.SCREEN_SHARE_AUDIO in allowed) add(VoiceSource.SCREEN_SHARE_AUDIO)
        }
        if (VoiceSource.CAMERA !in sources) camera?.stop(interrupted = true)
        if (VoiceSource.SCREEN_SHARE !in sources) screen?.stop(interrupted = true)
        current = current.copy(sources = sources)
        applyMicrophone()
        reportState()
        updateNotice()
    }

    private fun changedAudio(operation: VoiceOperation, silenced: Boolean) {
        val trace = client.beginVoice(operation, current.channelId)
        room?.setSpeakerMute(current.deafened)
        applyMicrophone()
        trace?.record(if (silenced) VoiceStep.MUTED else VoiceStep.APPLIED)
        latestChange = trace
        reportState()
        updateNotice()
    }

    private fun reportState() {
        val owner = media ?: return
        if (reporting?.isActive == true) return
        reporting = scope.launch {
            while (owner === media) {
                val (muted, silent) = current.micMuted to current.deafened
                val trace = latestChange
                latestChange = null
                runCatching { client.voiceUpdateState(muted, silent, trace) }
                if (muted == current.micMuted && silent == current.deafened) break
            }
        }
    }

    private fun microphoneFailed(step: VoiceStep) {
        client.beginVoice(VoiceOperation.MICROPHONE, current.channelId)?.record(step)
        current = current.copy(muteIntent = true, error = "Couldn’t use the microphone.")
        applyMicrophone()
        reportState()
        updateNotice()
    }

    private fun applyMicrophone() {
        val owner = media ?: return
        val local = owner.room.localParticipant
        val pub = local.getTrackPublication(Track.Source.MICROPHONE)
        if (pub != null) {
            mic = pub
            republishDeadline = null
        }
        val action = current.microphone(
            connected = owner.room.state == Room.State.CONNECTED,
            published = pub != null,
            publishPending = publishingMic?.isActive == true || mic?.muted == false,
        )
        if (action == MicAction.STOP) {
            owner.record(false)
            // The publication might already be in the SDK's republish list.
            mic?.muted = true
            if (!current.canSpeak) {
                pub?.track?.let { local.unpublishTrack(it) }
                mic = null
            }
            republishDeadline = null
            return
        }
        if (action == MicAction.WAIT) return
        if (foreground?.enableMicrophone() != true) {
            microphoneFailed(VoiceStep.DENIED)
            return
        }
        if (action == MicAction.RESUME) {
            micPending = false
            owner.record(true)
            pub?.muted = false
            return
        }
        publishingMic = scope.launch {
            if (owner !== media || current.micMuted) return@launch
            val trace = client.beginVoice(VoiceOperation.MICROPHONE, current.channelId)
            micPending = false
            owner.record(true)
            val success = runCatching { local.setMicrophoneEnabled(true) }.getOrDefault(false)
            if (owner !== media) return@launch
            if (success) {
                trace?.record(VoiceStep.CAPTURED)
                trace?.record(VoiceStep.PUBLISHED)
                applyMicrophone()
            } else {
                owner.record(false)
                trace?.record(VoiceStep.PUBLISH_FAILED)
                if (!current.micMuted) {
                    current = current.copy(muteIntent = true, error = "Couldn’t use the microphone.")
                    reportState()
                    updateNotice()
                }
            }
        }
    }

    private val recovering: Boolean get() = restoring || room?.state != Room.State.CONNECTED ||
        status.value != ConnectionStatus.Connected || seat?.requested != client.generation()

    private fun updateNotice() {
        val now = elapsedRealtime()
        outage = if (recovering) outage ?: now else null
        val show = outage?.let { now - it >= 2000 } == true
        if (current.reconnecting != show) current = current.copy(reconnecting = show)
        foreground?.refresh()
    }

    private fun tick() {
        updateNotice()
        val owner = seat ?: return
        if (!restoring && owner.requested != client.generation()) connectionChanged()
        val remote = playback ?: return
        if (remote.expired(current, recovering)) stopWatching()
        current = remote.tick(current, me, audio.communicationDevice != null)
        if (room?.state == Room.State.CONNECTED && !current.micMuted && mic?.muted == false &&
            room?.localParticipant?.getTrackPublication(Track.Source.MICROPHONE) == null) {
            if (republishDeadline == null) republishDeadline = elapsedRealtime() + 15000
            if (republishExpired && !restoring) connectionChanged()
        }
    }

    private val republishExpired get() = republishDeadline?.let { elapsedRealtime() >= it } == true &&
        !current.micMuted && room?.state == Room.State.CONNECTED &&
        room?.localParticipant?.getTrackPublication(Track.Source.MICROPHONE) == null

    private fun checkSeat(id: Long): Boolean {
        val owner = seat ?: return false
        if (client.status() != ConnectionStatus.Connected) return true
        val generation = client.generation()
        // Read directly: the UI flow can still hold the previous socket's snapshot.
        val present = client.state().voice.any { it.channelId == id && it.userId == me }
        if (!owner.removed(generation, present)) return true
        removed()
        return false
    }

    private fun removed() {
        val pending = seat.takeIf { restoring }
        end("You were removed from voice.", releaseSeat = false)
        removedDuringRestore = pending
    }

    private fun connectionChanged() {
        val owner = seat ?: return
        val id = current.channelId ?: return
        updateNotice()
        val online = status.value == ConnectionStatus.Connected && client.status() == ConnectionStatus.Connected
        val generation = client.generation()
        val cameraAllowed = online && client.hasChannelPermission(id, Permission.ENABLE_WEBCAM)
        val screenAllowed = online && client.hasChannelPermission(id, Permission.SHARE_SCREEN)
        if (!cameraAllowed || generation != owner.requested) camera?.stop(interrupted = true)
        if (!screenAllowed || generation != owner.requested) screen?.stop(interrupted = true)
        if (!online || !checkSeat(id)) return
        val canJoin = client.hasChannelPermission(id, Permission.JOIN_VOICE_CHANNELS)
        if (!canJoin) stopWatching() else confirmWatch()
        if (restoring || room?.state == Room.State.DISCONNECTED) return
        val revoked = room?.state == Room.State.RECONNECTING && canJoin && (
            VoiceSource.CAMERA in current.sources && !cameraAllowed ||
                VoiceSource.SCREEN_SHARE in current.sources && !screenAllowed ||
                current.canSpeak && !state.value.maySpeak(id))
        if (!owner.needsRestore(generation, room == null, revoked, republishExpired)) return
        restoring = true
        scope.launch { if (seat === owner) restore(owner, id) }
    }

    private suspend fun restore(owner: VoiceSeat, id: Long) {
        screen?.stop(interrupted = true)
        updateNotice()
        if (restoreTrace == null) restoreTrace = client.beginVoice(VoiceOperation.RESTORE, id)?.apply { record(VoiceStep.DISCONNECTED) }
        val trace = restoreTrace
        var fresh = false
        var lost = false
        var backoff = 1000L
        val deadline = elapsedRealtime() + 45000
        try {
            while (seat === owner && client.status() == ConnectionStatus.Connected && checkSeat(id)) {
                trace?.retry()
                owner.requested = client.generation()
                val grant = client.voiceRestoreOrJoin(id, current.micMuted, current.deafened, trace)
                fresh = !grant.restored
                if (seat !== owner || room?.state == Room.State.DISCONNECTED || owner.requested != client.generation()) return
                val existing = room
                if (existing != null && owner.keepRoom(grant.restored, current.sources, grant.sources, republishExpired)) {
                    current = current.copy(sources = grant.sources)
                    if (existing.state == Room.State.CONNECTED) connected(trace) else reconnectTrace = trace
                    restoreTrace = null
                    return
                }
                dropMedia()
                releasing?.join()
                if (seat !== owner || owner.requested != client.generation() || client.status() != ConnectionStatus.Connected) return
                try {
                    connect(grant, trace)
                    if (seat === owner) restoreTrace = null
                    return
                } catch (e: Exception) {
                    if (seat !== owner) return
                    dropMedia()
                    if (e !is RoomException.ConnectException && e !is IOException && e !is TimeoutCancellationException) throw e
                    delay(minOf(deadline - elapsedRealtime(), backoff))
                    if (seat !== owner || client.generation() != owner.requested || client.status() != ConnectionStatus.Connected) return
                    if (elapsedRealtime() >= deadline) throw e
                    backoff = minOf(backoff * 2, 7000L)
                }
            }
        } catch (e: Exception) {
            if (e is RipcordException.Network || e is RipcordException.Closed) lost = true
            else if (seat === owner) end(message(e))
        } finally {
            if (seat === owner) {
                restoring = false
                updateNotice()
                if (client.generation() != owner.requested || (room == null && !lost)) connectionChanged()
            }
            // Grace expired during the request and removal won the race. Only
            // release a newly admitted seat, never another device's transfer.
            if (fresh && removedDuringRestore === owner && owner.requested == client.generation()) {
                runCatching { client.voiceLeave() }
            }
        }
    }

    private fun message(e: Exception) = (e as? RipcordException.Api)?.detail ?: "Couldn’t connect to voice. Try again."
}

private fun ClientState.maySpeak(channel: Long): Boolean = channels.any { it.id == channel && !it.private } ||
    channelPermissions.any { it.channelId == channel && ChannelPermission.SPEAK in it.permissions }
