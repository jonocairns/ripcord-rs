import AVFoundation
import Foundation
import LiveKit
import Observation
import UIKit
import os

/// The voice call: the seat on the Ripcord server and the LiveKit room that
/// carries its media.
///
/// Publishes the microphone, camera and screen when permitted. Subscribes
/// to every microphone and one camera or screen share with its audio.
/// After the Ripcord connection comes back (its
/// generation changes), it takes back its seat with `voice.restoreOrJoin`
/// and keeps the room if LiveKit can still recover it.
@MainActor
@Observable
final class VoiceModel {
    /// The decoded size and frame count of the watched share.
    struct WatchedVideo: Equatable, Sendable {
        var width: Int32 = 0
        var height: Int32 = 0
        var frames = 0
    }

    /// The channel the call is in, once LiveKit connected.
    private(set) var channelId: Int64?
    private(set) var showsReconnecting = false
    private let reconnectDelay = ReconnectDelay()
    /// The channel being joined.
    private(set) var joiningChannel: Int64?
    /// What the token lets this user publish.
    private(set) var sources: [VoiceSource] = []
    /// Whether the user muted, apart from deafening.
    private(set) var muteIntent = false
    private(set) var deafened = false
    private(set) var speakerOn: Bool? {
        didSet {
            #if !targetEnvironment(simulator)
                // Only the actual receiver route should blank the screen at the ear.
                if speakerOn != oldValue {
                    UIDevice.current.isProximityMonitoringEnabled = speakerOn == false
                }
            #endif
        }
    }
    @ObservationIgnored private var receiverSession: SessionRequirementHandle?
    /// Users heard in the last half second. While deafened nothing is
    /// heard, so it shows who LiveKit says is speaking instead.
    private(set) var speaking: Set<Int64> = []
    /// Only affects playout in this signed-in session, never the server seat.
    private(set) var mutedForMe: Set<Int64> = []
    private let playoutQueue = DispatchQueue(label: "nz.ripcord.playout", qos: .userInitiated)
    let camera = CallCamera()
    let screen = CallScreen()
    /// One person can publish both a camera and a screen.
    private(set) var videos: [VoiceRules.Video] = []
    /// The user's choice for this call, even while LiveKit replaces tracks.
    private(set) var watching: VoiceRules.Video?
    @ObservationIgnored private var pendingWatch = VoiceRules.PendingWatch()
    @ObservationIgnored private var missingShareSince: ContinuousClock.Instant?
    private(set) var watchedTrack: RemoteVideoTrack?
    private(set) var watchedVideo = WatchedVideo()
    /// Whether the room holds any track of ours.
    private(set) var publishing = false
    var errorMessage: String?

    var canSpeak: Bool { VoiceRules.canSpeak(sources) }
    /// Whether the microphone sends nothing.
    var micMuted: Bool {
        VoiceRules.micMuted(intent: muteIntent, deafened: deafened, canSpeak: canSpeak)
    }

    let myId: Int64
    @ObservationIgnored private let client: Client
    @ObservationIgnored private let serverURL: String
    @ObservationIgnored private var room: Room?
    @ObservationIgnored private var events: RoomEvents?
    // A channel can be left and rejoined while an earlier request is suspended.
    @ObservationIgnored private var callID = UUID()
    @ObservationIgnored private var signingOut = false
    @ObservationIgnored private var applyingMic = false
    @ObservationIgnored private var micNeedsUpdate = false
    // A full reconnect removes the publication but retains its unmuted
    // track until the SDK's detached republish succeeds or fails.
    @ObservationIgnored private weak var microphone: LocalAudioTrack?
    @ObservationIgnored private var republishDeadline: ContinuousClock.Instant?
    // LiveKit starts process-wide recording before it has a sender to
    // unpublish. A replacement Room may belong to another SessionModel.
    private static weak var recordingOwner: Room?
    private static let recordingQueue = DispatchQueue(label: "nz.ripcord.recording", qos: .userInitiated)
    @ObservationIgnored private var reportingState = false
    @ObservationIgnored private var latestChange: VoiceTrace?
    #if DEBUG
        enum JoinStep { case admitted, restoring, restored, readmitted, connected }
        @ObservationIgnored var beforeResumingJoin: ((JoinStep) async throws -> Void)?
        @ObservationIgnored var beforeMicEnable: ((Room) async throws -> Void)?
    #endif
    /// The connection on which we last requested the seat. Connecting
    /// LiveKit doesn't take the seat back on a newer connection.
    @ObservationIgnored private var generation: UInt64 = 0
    @ObservationIgnored private var seatedGeneration: UInt64?
    @ObservationIgnored private var restoring = false
    @ObservationIgnored private var removedDuringRestore: UUID?
    @ObservationIgnored private var restoreTrace: VoiceTrace?
    @ObservationIgnored private var reconnectTrace: VoiceTrace?
    @ObservationIgnored private var audioProbe: PlaybackProbe?
    @ObservationIgnored private var videoProbe: PlaybackProbe?
    @ObservationIgnored let activity = VoiceActivity()
    @ObservationIgnored private var channelName = "Voice"
    /// The subscription asked of each remote publication. Keyed by the
    /// object: a full LiveKit reconnect makes new publications with the same
    /// sids, which start unsubscribed. Holding the publication keeps its
    /// address from being reused while it is a key.
    @ObservationIgnored private var subscriptions:
        [ObjectIdentifier: (publication: RemoteTrackPublication, wanted: Bool)] = [:]
    /// A level meter on each subscribed microphone, by track sid.
    @ObservationIgnored private var meters:
        [String: (userId: Int64, track: RemoteAudioTrack, meter: LevelMeter)] = [:]
    @ObservationIgnored private let frameCounter = FrameCounter()
    @ObservationIgnored private var countedTrack: RemoteVideoTrack?
    @ObservationIgnored private var ticker: Task<Void, Never>?
    @ObservationIgnored private let log = Logger(subsystem: "nz.ripcord", category: "voice")

    init(client: Client, serverURL: String, myId: Int64) {
        self.client = client
        self.serverURL = serverURL
        self.myId = myId
    }

    /// Takes a seat in `channelId` and connects its media, leaving any other
    /// call first.
    func join(_ channelId: Int64, muted: Bool? = nil) async {
        guard !signingOut, joiningChannel == nil, self.channelId != channelId else { return }
        let switching = self.channelId != nil
        clearCall()
        let previous = dropMedia()
        // Set intent before requesting a seat or opening input, never by
        // toggling an already live mic. Only a muted switch keeps deafen.
        if let muted {
            muteIntent = muted
            if !switching || !muted { deafened = false }
        }
        let id = callID
        joiningChannel = channelId
        defer { if id == callID { joiningChannel = nil } }
        errorMessage = nil
        // Leaving the old room deactivates the audio session, which would
        // cut the cue, so it plays after that but before the network.
        // `joiningChannel` shows that the connection is still under way.
        await previous?.value
        guard id == callID else { return }
        InteractionSounds.play(.join)
        let trace = client.beginVoice(operation: .join, channelId: channelId)
        do {
            generation = client.generation()
            let joined = try await client.voiceJoin(
                channelId: channelId, micMuted: muteIntent || deafened, soundMuted: deafened, trace: trace)
            #if DEBUG
                try await beforeResumingJoin?(.admitted)
            #endif
            guard id == callID else { trace?.record(step: .cancelled); return }
            try await connect(joined, trace: trace)
        } catch {
            guard id == callID else { trace?.record(step: .cancelled); return }
            log.error("joining voice failed: \((error as NSError).code)")
            errorMessage = Self.message(for: error)
            if await disconnect() { try? await client.voiceLeave() }
        }
    }

    /// Ends the call: the media stops first, then the seat.
    func leave() async {
        guard channelId != nil || joiningChannel != nil else { return }
        guard await disconnect() else { return }
        // Also while still connecting, which ends the call the Join cue
        // started. After the disconnect, because LiveKit then deactivates
        // the audio session, which would cut a clip already playing.
        InteractionSounds.play(.leave)
        do {
            try await client.voiceLeave()
        } catch {
            log.error("leaving voice failed: \((error as NSError).code)")
        }
    }

    /// Leaves on sign-out, so others do not see the seat for its grace
    /// period. Waits at most a second for the server.
    func leaveForSignOut() async {
        signingOut = true
        guard channelId != nil || joiningChannel != nil else { return }
        close()
        let left = OSAllocatedUnfairLock(initialState: false)
        Task {
            try? await client.voiceLeave()
            left.withLock { $0 = true }
        }
        let deadline = ContinuousClock.now + .seconds(1)
        while !left.withLock({ $0 }), ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(50))
        }
    }

    /// Stops the media when the session ends. The server frees the seat
    /// after its grace period.
    func close() {
        clearCall()
        _ = dropMedia()
    }

    /// Mutes or unmutes. Unmuting while deafened undeafens too.
    func toggleMute() {
        guard channelId != nil, canSpeak else { return }
        if deafened && micMuted {
            deafened = false
            muteIntent = false
        } else {
            muteIntent.toggle()
        }
        changedAudio(.mute, silenced: micMuted)
        InteractionSounds.play(muteIntent ? .mute : .unmute, changingMicrophone: true)
    }

    /// Deafening stops all incoming audio and the microphone.
    func toggleDeafen() {
        guard channelId != nil else { return }
        let wasMuted = micMuted
        deafened.toggle()
        changedAudio(.deafen, silenced: deafened)
        InteractionSounds.play(deafened ? .deafen : .undeafen, changingMicrophone: wasMuted != micMuted)
    }

    func toggleMuteForMe(_ userId: Int64) {
        guard let channelId, userId != myId,
              client.state().voice.contains(where: { $0.channelId == channelId && $0.userId == userId }) else { return }
        if !mutedForMe.insert(userId).inserted { mutedForMe.remove(userId) }
        for entry in meters.values where entry.userId == userId {
            setPlayout(entry.track, for: userId)
        }
    }

    // LiveKit's volume setter waits for WebRTC's signalling thread. Order
    // rapid toggles off the main actor. Screen-share audio is independent.
    private func setPlayout(_ track: RemoteAudioTrack, for userId: Int64) {
        let muted = mutedForMe.contains(userId)
        playoutQueue.async { track.volume = muted ? 0 : 1 }
    }

    func refreshAudioRoute() {
        guard channelId != nil else { return }
        let outputs: [AVAudioSession.Port]
        if Self.syntheticAudio {
            // Synthetic calls have no device route. Exercise LiveKit's preference only.
            outputs = [AudioManager.shared.isSpeakerOutputPreferred ? .builtInSpeaker : .builtInReceiver]
        } else {
            outputs = AVAudioSession.sharedInstance().currentRoute.outputs.map(\.portType)
        }
        speakerOn = VoiceRules.speakerOn(hasReceiver: UIDevice.current.userInterfaceIdiom == .phone, outputs: outputs)
    }

    func toggleSpeaker() {
        // A headset may have connected since the button was drawn.
        guard let speakerOn else { return }
        refreshAudioRoute()
        guard self.speakerOn == speakerOn else { return }
        let audio = AudioManager.shared
        let failure = "Couldn’t switch to the earpiece."
        if errorMessage == failure { errorMessage = nil }
        audio.isSpeakerOutputPreferred = !speakerOn
        if speakerOn && !Self.syntheticAudio {
            // LiveKit 2.21 ignores the preference in .playback. Keep .playAndRecord
            // through listen-only, mute and room replacement. This only configures
            // the session; it neither starts input nor publishes a microphone.
            do {
                receiverSession = try audio.acquireSessionRequirement(.playbackAndRecording)
            } catch {
                audio.isSpeakerOutputPreferred = true
                errorMessage = failure
            }
        } else {
            receiverSession = nil
        }
        refreshAudioRoute()
    }

    // Gate the existing signal paths before awaiting LiveKit, the server or a cue.
    private func gateAudio() {
        let mixer = AudioManager.shared.mixer
        mixer.micVolume = micMuted ? 0 : 1
        mixer.outputVolume = deafened ? 0 : 1
    }

    private func changedAudio(_ operation: VoiceOperation, silenced: Bool) {
        defer { updateActivity() }
        guard let room else { return }
        let trace = client.beginVoice(operation: operation, channelId: channelId)
        gateAudio()
        trace?.record(step: silenced ? .muted : .applied)
        latestChange = trace
        Task { if self.room === room { await applyMicrophone() } }
    }

    func shareCamera(_ position: AVCaptureDevice.Position) {
        guard let room, let channelId, !reconnecting, sources.contains(.camera),
            client.hasChannelPermission(channelId: channelId, permission: .enableWebcam) else { return }
        camera.share(position, in: room, trace: client.beginVoice(operation: .camera, channelId: channelId))
    }

    func shareScreen(confirm: Bool = false) {
        guard let room, let channelId, !reconnecting, sources.contains(.screenShare),
              client.hasChannelPermission(channelId: channelId, permission: .shareScreen) else {
            screen.stop(interrupted: true)
            return
        }
        if confirm {
            screen.confirm(in: room)
        } else if screen.phase == .idle {
            screen.request(trace: client.beginVoice(operation: .screen, channelId: channelId))
        }
    }

    func watch(_ video: VoiceRules.Video) {
        guard videos.contains(video) else { return }
        let operation: VoiceOperation = video.feed == .camera ? .watchCamera : .watchScreen
        videoProbe = PlaybackProbe(client.beginVoice(operation: operation, channelId: channelId))
        videoProbe?.expectMedia()
        watching = video
        pendingWatch.publisher = video.userId
        missingShareSince = nil
        sync()
    }

    func stopWatching() {
        videoProbe = nil
        watching = nil
        pendingWatch.publisher = nil
        Task { try? await client.voiceWatch(publisherId: nil, trace: nil) }
        sync()
    }

    private func confirmWatch() {
        guard let watching, pendingWatch.publisher == watching.userId else { return }
        let sharing = client.state().voice.contains {
            $0.channelId == channelId && $0.userId == watching.userId
                && (watching.feed == .camera ? $0.state.webcamEnabled : $0.state.sharingScreen)
        }
        if let publisher = pendingWatch.confirm(subscribed: watchedTrack != nil, sharing: sharing) {
            let trace = videoProbe?.trace
            Task {
                if watching.feed == .camera {
                    try? await client.voiceWatchCamera(publisherId: publisher, trace: trace)
                } else {
                    try? await client.voiceWatch(publisherId: publisher, trace: trace)
                }
            }
        }
    }

    /// Takes the seat back after the Ripcord connection reconnected, and the
    /// media back after LiveKit's session ended while the seat lasted.
    func connectionChanged(_ status: ConnectionStatus, state: ClientState) {
        guard let channelId else { return }
        channelName = state.channels.first { $0.id == channelId }?.name ?? "Voice"
        updateActivity()
        if camera.position != nil, status != .connected || !client.hasChannelPermission(channelId: channelId, permission: .enableWebcam) {
            camera.stop(interrupted: true)
        }
        if screen.phase != .idle, status != .connected || client.generation() != generation
            || !client.hasChannelPermission(channelId: channelId, permission: .shareScreen) {
            screen.stop(interrupted: true)
        }
        guard status == .connected, checkSeat(channelId, state) else { return }
        confirmWatch()
        if watching != nil,
            !client.hasChannelPermission(channelId: channelId, permission: .joinVoiceChannels)
        {
            stopWatching()
        }
        if !restoring, needsRecovery(channelId, state) { scheduleRecovery() }
    }

    // A fresh snapshot may be empty until restoreOrJoin takes the seat
    // back. Once observed, its removal is final even if /rtc is down.
    private func checkSeat(_ channelId: Int64, _ state: ClientState) -> Bool {
        let current = client.generation()
        if state.voice.contains(where: { $0.userId == myId && $0.channelId == channelId }) {
            seatedGeneration = current
        } else if seatedGeneration == current {
            removedFromVoice()
            return false
        }
        return true
    }

    private func removedFromVoice() {
        let removed = restoring ? callID : nil
        close()
        removedDuringRestore = removed
        InteractionSounds.play(.leave)
        errorMessage = "You were removed from voice."
    }

    private func needsRecovery(_ channelId: Int64, _ state: ClientState) -> Bool {
        client.generation() != generation || room == nil || reconnectingWithRevokedSource(channelId, state)
    }

    private func scheduleRecovery() {
        let id = callID
        Task {
            guard id == callID, let channelId, !restoring, needsRecovery(channelId, client.state()) else { return }
            await recover()
        }
    }

    // A full SDK reconnect reuses its token on every attempt. The proxy
    // rejects even an unused video grant once Ripcord has withdrawn it.
    private func reconnectingWithRevokedSource(_ channel: Int64, _ state: ClientState) -> Bool {
        guard room?.connectionState == .reconnecting, seatedGeneration == generation,
            client.hasChannelPermission(channelId: channel, permission: .joinVoiceChannels)
        else { return false }
        if sources.contains(.camera), !client.hasChannelPermission(channelId: channel, permission: .enableWebcam) {
            return true
        }
        if sources.contains(.screenShare), !client.hasChannelPermission(channelId: channel, permission: .shareScreen) {
            return true
        }
        return canSpeak && state.channels.contains { $0.id == channel && $0.private }
            && !state.channelPermissions.contains { $0.channelId == channel && $0.permissions.contains(.speak) }
    }

    private var republishExpired: Bool {
        guard let republishDeadline, !micMuted, let room, room.connectionState == .connected else { return false }
        return .now >= republishDeadline && room.localParticipant.localAudioTracks.isEmpty
    }

    /// Takes back the seat with `voice.restoreOrJoin`. A restored seat keeps
    /// its room unless its microphone failed to republish or its old token
    /// grants a revoked source. Mute, deafen and watching carry over.
    func recover() async {
        // A disconnected room still owns its pending delegate callback.
        // Wait for it: removal and transfer must win over a listed seat.
        guard let channelId, !restoring, client.status() == .connected,
            room?.connectionState != .disconnected, checkSeat(channelId, client.state()) else { return }
        screen.stop(interrupted: true)
        let id = callID
        var connectionLost = false
        var freshSeat = false
        restoring = true
        updateActivity()
        defer {
            if id == callID {
                let active = client.status() == .connected && checkSeat(channelId, client.state())
                restoring = false
                updateActivity()
                // A reconnect or a lost room can arrive during any await.
                // LiveKit's own reconnect, by itself, needs no further request.
                if active, generation != client.generation() || (room == nil && !connectionLost) {
                    scheduleRecovery()
                }
            }
            // The old seat expired but restoreOrJoin created another. Only
            // release that grant if no transfer or new call took its place.
            if freshSeat, removedDuringRestore == id {
                Task {
                    guard removedDuringRestore == id, client.generation() == generation else { return }
                    try? await client.voiceLeave()
                }
            }
        }
        if restoreTrace == nil {
            restoreTrace = client.beginVoice(operation: .restore, channelId: channelId)
            restoreTrace?.record(step: .disconnected)
        }
        let trace = restoreTrace
        do {
            let joined = try await restoreSeat(channelId, trace: trace)
            freshSeat = !joined.restored
            // Grace can expire between checking the seat and taking it back.
            // LiveKit stores the removal reason before dispatching its delegate.
            if id == callID, let room, room.connectionState == .disconnected,
                room.disconnectError?.type == .participantRemoved {
                roomDisconnected(room, reason: .participantRemoved)
            }
            guard id == callID, room?.connectionState != .disconnected else { return }
            let revoked = !Set(sources).isSubset(of: joined.sources)
            if joined.restored, !revoked, let room, !republishExpired {
                sources = joined.sources
                if room.connectionState == .connected {
                    mediaRestored(trace)
                } else {
                    reconnectTrace = trace
                }
                sync()
                await applyMicrophone()
            } else {
                try await replaceRoom(joined, trace: trace, freshSeat: &freshSeat)
            }
            if id == callID { restoreTrace = nil }
        } catch RipcordError.Network, RipcordError.Closed {
            // Don't retry a missing room on the same broken connection.
            connectionLost = true
        } catch {
            guard id == callID else { return }
            log.error("restoring the voice seat failed: \((error as NSError).code)")
            errorMessage = Self.message(for: error)
            InteractionSounds.play(.leave)
            if await disconnect() { try? await client.voiceLeave() }
        }
    }

    private func restoreSeat(_ channelId: Int64, trace: VoiceTrace?) async throws -> VoiceJoinOutput {
        #if DEBUG
            let id = callID
            try await beforeResumingJoin?(.restoring)
            guard id == callID else { throw CancellationError() }
        #endif
        trace?.retry()
        generation = client.generation()
        let joined = try await client.voiceRestoreOrJoin(
            channelId: channelId, micMuted: micMuted, soundMuted: deafened, trace: trace)
        #if DEBUG
            try await beforeResumingJoin?(joined.restored ? .restored : .readmitted)
        #endif
        return joined
    }

    // Ripcord can grant a seat before /rtc is reachable. A replacement
    // has no SDK reconnect loop, so retry its initial connection here.
    private func replaceRoom(_ joined: VoiceJoinOutput, trace: VoiceTrace?, freshSeat: inout Bool) async throws {
        let id = callID
        let deadline = ContinuousClock.now + .seconds(45)
        var delay = 1
        var grant = joined
        await dropMedia()?.value
        while id == callID, client.status() == .connected, client.generation() == generation {
            do {
                try await connect(grant, trace: trace)
                return
            } catch {
                guard id == callID else { return }
                let reason = (error as? LiveKitError)?.type
                if let room, reason == .participantRemoved || reason == .duplicateIdentity {
                    roomDisconnected(room, reason: reason)
                    return
                }
                await dropMedia()?.value
                guard id == callID, client.status() == .connected, client.generation() == generation else { return }
                switch reason {
                case .network, .timedOut, .serverPingTimedOut, .serverShutdown: break
                default: throw error
                }
                try await Task.sleep(until: min(deadline, .now + .seconds(delay)), clock: .continuous)
                guard id == callID, client.status() == .connected, client.generation() == generation,
                    checkSeat(joined.channelId, client.state()) else { return }
                guard ContinuousClock.now < deadline else { throw error }
                delay = min(delay * 2, 7)
                grant = try await restoreSeat(joined.channelId, trace: trace)
                // Removal can end the loop while this retry admits a new seat.
                freshSeat = !grant.restored
            }
        }
    }

    // MARK: Media

    // Querying WebRTC's rendering mode can wait on its audio worker during a route change.
    #if DEBUG && targetEnvironment(simulator)
        private static let syntheticAudio = SyntheticAudio.enableIfRequested()
    #else
        private static let syntheticAudio = false
    #endif

    /// The audio session for voice chat. On the simulator, with
    /// RIPCORD_SYNTHETIC_AUDIO=1, a tone replaces the host's audio devices.
    private static let captureOptions: AudioCaptureOptions = {
        // Noise suppression otherwise learns to remove the steady tone.
        let options: AudioCaptureOptions = syntheticAudio ? .noProcessing : AudioCaptureOptions()
        // Mute without restarting the engine under the cue. Input can stay
        // open while muted and iOS may play its own sound alongside ours.
        do {
            try AudioManager.shared.set(microphoneMuteMode: .voiceProcessing)
        } catch {
            Logger(subsystem: "nz.ripcord", category: "voice")
                .error("setting the mute mode failed: \((error as NSError).code)")
        }
        return options
    }()

    private func connect(_ joined: VoiceJoinOutput, trace: VoiceTrace?) async throws {
        guard let url = VoiceRules.livekitURL(serverURL) else {
            trace?.record(step: .connectFailed)
            throw RipcordError.Network(message: "no LiveKit URL for \(serverURL)")
        }
        let events = RoomEvents(self)
        // livekit-server 1.14.0 refuses one peer connection's offers on a
        // host with many interfaces, as the desktop app found.
        let room = Room(
            delegate: events,
            connectOptions: ConnectOptions(autoSubscribe: false),
            roomOptions: RoomOptions(
                defaultAudioCaptureOptions: Self.captureOptions,
                dataStreamOptions: DataStreamOptions(), suspendLocalVideoTracksInBackground: false,
                reportRemoteTrackStatistics: true,
                singlePeerConnection: false))
        self.room = room
        self.events = events
        sources = joined.sources
        await InteractionSounds.willConnect(room)
        guard self.room === room else { trace?.record(step: .cancelled); return }
        // The preference is process-wide. Reset for a new call, never a replacement room.
        if channelId == nil { AudioManager.shared.isSpeakerOutputPreferred = true }
        gateAudio()
        if client.state().voice.contains(where: { $0.userId == myId && $0.channelId == joined.channelId }) {
            seatedGeneration = client.generation()
        }
        do {
            try await room.connect(url: url, token: joined.token)
            #if DEBUG
                try await beforeResumingJoin?(.connected)
            #endif
        } catch {
            guard self.room === room else { trace?.record(step: .cancelled); return }
            let timeout = (error as? LiveKitError)?.type == .timedOut || (error as? URLError)?.code == .timedOut
            trace?.record(step: timeout ? .timedOut : .connectFailed)
            throw error
        }
        // Left while connecting.
        guard self.room === room else {
            trace?.record(step: .cancelled)
            await room.disconnect()
            return
        }
        mediaRestored(trace)
        channelId = joined.channelId
        refreshAudioRoute()
        connectionChanged(client.status(), state: client.state())
        guard self.room === room else { return }
        startTicker()
        sync()
        await applyMicrophone()
    }

    /// Only the call that still owns the seat can send voice.leave.
    private func disconnect() async -> Bool {
        clearCall()
        let id = callID
        await dropMedia()?.value
        await Self.waitForRecordingStop()
        return id == callID
    }

    /// End the call before suspending so an in-flight restore can't resume it.
    private func clearCall() {
        camera.stop()
        screen.stop()
        callID = UUID()
        seatedGeneration = nil
        removedDuringRestore = nil
        joiningChannel = nil
        restoring = false
        restoreTrace = nil
        channelId = nil
        speakerOn = nil
        receiverSession = nil
        reconnectDelay.reset()
        showsReconnecting = false
        activity.end()
        sources = []
        pendingWatch.publisher = nil
        watching = nil
    }

    /// Detaches the room and its decoded media without ending the call.
    private func dropMedia() -> Task<Void, Never>? {
        let room = room
        camera.stop(interrupted: true)
        screen.stop(interrupted: true)
        if let room {
            AudioManager.shared.mixer.micVolume = 0
            AudioManager.shared.mixer.outputVolume = 0
            if Self.recordingOwner === room {
                Self.recordingOwner = nil
                Self.stopUnownedRecording()
            }
        }
        microphone = nil
        republishDeadline = nil
        applyingMic = false
        reportingState = false
        latestChange = nil
        audioProbe = nil
        videoProbe = nil
        reconnectTrace = nil
        self.room = nil
        events = nil
        ticker?.cancel()
        ticker = nil
        for entry in meters.values { entry.track.remove(audioRenderer: entry.meter) }
        meters = [:]
        countedTrack?.remove(videoRenderer: frameCounter)
        countedTrack = nil
        frameCounter.reset()
        subscriptions = [:]
        speaking = []
        videos = []
        publishing = false
        missingShareSince = nil
        watchedTrack = nil
        watchedVideo = WatchedVideo()
        guard let room else { return nil }
        return Task {
            await room.disconnect()
            InteractionSounds.disconnected(room)
        }
    }

    // SDK-managed republish can start capture even after disconnect. Hold
    // input closed until a live room claims it, without disabling playout.
    private static func setInputAvailable(_ available: Bool) {
        recordingQueue.async {
            do {
                let audio = AudioManager.shared
                // Manual rendering has no output device. An output-only
                // render loop would pull from a disconnected input graph.
                try audio.setEngineAvailability(.init(
                    isInputAvailable: available, isOutputAvailable: available || !audio.isManualRenderingMode))
            } catch {
                Logger(subsystem: "nz.ripcord", category: "voice")
                    .error("setting input availability failed: \((error as NSError).code)")
            }
        }
    }

    private static func stopUnownedRecording() {
        guard recordingOwner == nil else { return }
        recordingQueue.async {
            do { try AudioManager.shared.stopLocalRecording() }
            catch {
                Logger(subsystem: "nz.ripcord", category: "voice")
                    .error("stopping capture failed: \((error as NSError).code)")
            }
        }
        setInputAvailable(false)
    }

    private static func waitForRecordingStop() async {
        await withCheckedContinuation { done in
            recordingQueue.async { done.resume() }
        }
    }

    /// Coalesce taps during a device restart. Only the current room may
    /// reopen input, and only if the latest intent still needs it.
    private func applyMicrophone() async {
        guard let room else { return }
        gateAudio()
        reportState(in: room)
        if applyingMic {
            micNeedsUpdate = true
            return
        }
        applyingMic = true
        defer { if self.room === room { applyingMic = false } }
        let local = room.localParticipant
        while self.room === room {
            micNeedsUpdate = false
            let enabled = !micMuted
            let allowed = canSpeak
            if enabled, Self.recordingOwner !== room {
                Self.recordingOwner = room
                Self.setInputAvailable(true)
                await Self.waitForRecordingStop()
                guard self.room === room, !micMuted else { continue }
            }
            let mic = local.trackPublications.values.first { $0.source == .microphone } as? LocalTrackPublication
            if !allowed {
                // TrackUnpublished can arrive before Speak is revoked. The
                // old track is no longer waiting for an SDK republish.
                microphone = nil
                republishDeadline = nil
            }
            if mic == nil, !enabled {
                if Self.recordingOwner === room {
                    await releaseRecording(in: room)
                    if micNeedsUpdate { continue }
                }
                return
            }
            // Creating a track in this room would race the SDK sender.
            if mic == nil, microphone?.isMuted == false { return }
            let trace = client.beginVoice(operation: .microphone, channelId: channelId)
            do {
                if !allowed, let mic {
                    try await local.unpublish(publication: mic)
                } else if (mic?.isMuted ?? true) != micMuted {
                    #if DEBUG
                        if enabled { try await beforeMicEnable?(room) }
                    #endif
                    let publication = try await local.setMicrophone(enabled: enabled)
                    if enabled && (self.room !== room || publication == nil) {
                        await releaseRecording(in: room)
                    }
                    guard self.room === room else { return }
                    if enabled {
                        if let publication {
                            microphone = publication.track as? LocalAudioTrack
                            errorMessage = nil
                            trace?.record(step: .captured)
                            trace?.record(step: .published)
                        } else {
                            trace?.record(step: .publishFailed)
                        }
                    }
                }
            } catch {
                if enabled { await releaseRecording(in: room) }
                guard self.room === room else { return }
                switch (error as? LiveKitError)?.type {
                case .deviceAccessDenied?, .deviceNotFound?, .audioEngine?, .audioSession?:
                    trace?.record(step: .captureFailed)
                default: trace?.record(step: .publishFailed)
                }
                log.error("updating the microphone failed: \((error as NSError).code)")
                errorMessage = "Couldn't use the microphone."
            }
            if !micNeedsUpdate, enabled == !micMuted, allowed == canSpeak { return }
        }
    }

    private func releaseRecording(in room: Room) async {
        if Self.recordingOwner === room { Self.recordingOwner = nil }
        Self.stopUnownedRecording()
        await Self.waitForRecordingStop()
    }

    fileprivate func microphonePublished(in room: Room) async {
        guard self.room === room, room.localParticipant.trackPublications.values.contains(where: {
            $0.source == .microphone
        }) else { return }
        republishDeadline = nil
        if micMuted { await applyMicrophone() }
    }

    /// Keep writes ordered without making a device restart wait on a reply.
    private func reportState(in room: Room) {
        guard !reportingState else { return }
        reportingState = true
        Task {
            defer { if self.room === room { reportingState = false } }
            while self.room === room {
                let (muted, silent) = (micMuted, deafened)
                let trace = latestChange
                latestChange = nil
                do {
                    _ = try await client.voiceUpdateState(micMuted: muted, soundMuted: silent, trace: trace)
                } catch {
                    log.error("reporting the voice state failed: \((error as NSError).code)")
                }
                if muted == micMuted, silent == deafened {
                    if self.room === room { latestChange = nil }
                    return
                }
            }
        }
    }

    private var reconnecting: Bool {
        restoring || room?.connectionState != .connected
            || client.status() != .connected || client.generation() != generation
    }

    private func updateActivity() {
        guard channelId != nil else { return }
        if reconnecting {
            reconnectDelay.start { [weak self] in
                guard let self, reconnecting else { return }
                showsReconnecting = true
                publishActivity()
            }
        } else {
            reconnectDelay.reset()
            showsReconnecting = false
        }
        publishActivity()
    }

    private func publishActivity() {
        activity.show(.init(channel: channelName, reconnecting: showsReconnecting, muted: micMuted))
    }

    private func mediaRestored(_ trace: VoiceTrace?) {
        reconnectTrace = nil
        trace?.record(step: .connected)
        audioProbe = PlaybackProbe(trace)
        if watching != nil {
            videoProbe = PlaybackProbe(trace)
            videoProbe?.expectMedia()
        }
    }

    /// Reads the room again: who shares, what to subscribe to, and the
    /// meters and frame counter on what arrives.
    fileprivate func sync() {
        updateActivity()
        guard let room, channelId != nil else { return }
        if room.connectionState != .connected { camera.stop(interrupted: true) }
        if room.connectionState == .reconnecting, reconnectTrace == nil {
            reconnectTrace = client.beginVoice(operation: .reconnect, channelId: channelId)
            reconnectTrace?.record(step: .disconnected)
            reconnectTrace?.retry()
            // The permission update may have arrived during the SDK's
            // quick attempt, which still reports itself as connected.
            connectionChanged(client.status(), state: client.state())
            guard self.room === room else { return }
        } else if room.connectionState == .connected, let trace = reconnectTrace {
            mediaRestored(trace)
        }
        var remotes: [(userId: Int64, feed: VoiceRules.Feed, publication: RemoteTrackPublication)] = []
        var live = Set<VoiceRules.Video>()
        for participant in room.remoteParticipants.values {
            guard let userId = VoiceRules.userId(identity: participant.identity?.stringValue)
            else { continue }
            for case let publication as RemoteTrackPublication in participant.trackPublications.values {
                let feed: VoiceRules.Feed = switch publication.source {
                case .microphone: .microphone
                case .screenShareVideo: .screen
                case .screenShareAudio: .screenAudio
                case .camera: .camera
                default: .other
                }
                if !publication.isMuted, feed == .screen || feed == .camera {
                    live.insert(.init(userId: userId, feed: feed))
                }
                remotes.append((userId, feed, publication))
            }
        }

        let ordered = live.sorted { $0.userId == $1.userId ? $0.feed == .screen : $0.userId < $1.userId }
        if ordered != videos { videos = ordered }
        // Don't subscribe to share audio until the matching video is live.
        let liveWatch = watching.flatMap { live.contains($0) ? $0 : nil }

        var wanted: [ObjectIdentifier: (publication: RemoteTrackPublication, wanted: Bool)] = [:]
        var microphones: [String: (userId: Int64, track: RemoteAudioTrack)] = [:]
        var video: RemoteVideoTrack?
        for (userId, feed, publication) in remotes {
            let isVideo = feed == .screen || feed == .camera
            let want = VoiceRules.subscribe(
                feed, of: userId, watching: liveWatch, muted: publication.isMuted)
            let sid = publication.sid.stringValue
            let key = ObjectIdentifier(publication)
            // A mute on the publication we were watching ends that share.
            // A replacement can start muted until its publisher has a seat.
            if watching == VoiceRules.Video(userId: userId, feed: feed), liveWatch == nil,
                subscriptions[key]?.wanted == true
            {
                watching = nil
                pendingWatch.publisher = nil
            }
            wanted[key] = (publication, want)
            let probe = feed == .microphone ? audioProbe : (isVideo ? videoProbe : nil)
            if want { probe?.expectMedia() }
            // As on desktop, keep a negotiated video receiver. Re-subscribing
            // to the same SID can report success without delivering frames.
            // Pause delivery at the SFU, including after a quick reconnect
            // resets the SDK's track settings.
            let hasReceiver = isVideo && publication.isSubscribed
            if subscriptions[key]?.wanted != want || (hasReceiver && publication.isEnabled != want) {
                Task { [weak self] in
                    guard self?.subscriptions[key]?.wanted == want else { return }
                    do {
                        if hasReceiver {
                            try await publication.set(enabled: want)
                        } else {
                            try await publication.set(subscribed: want)
                        }
                    } catch {
                        if want { probe?.failedSubscription() }
                        // Asked again at the next sync.
                        self?.subscriptions[key] = nil
                    }
                }
            }
            guard want else { continue }
            if publication.track != nil { probe?.subscribed() }
            if feed == .microphone, let track = publication.track as? RemoteAudioTrack {
                microphones[sid] = (userId, track)
            }
            if isVideo, let track = publication.track as? RemoteVideoTrack {
                video = track
            }
        }
        subscriptions = wanted

        for (sid, entry) in meters where microphones[sid]?.track !== entry.track {
            entry.track.remove(audioRenderer: entry.meter)
            meters[sid] = nil
        }
        for (sid, mic) in microphones where meters[sid] == nil {
            if mutedForMe.contains(mic.userId) { setPlayout(mic.track, for: mic.userId) }
            let meter = LevelMeter()
            mic.track.add(audioRenderer: meter)
            meters[sid] = (mic.userId, mic.track, meter)
        }

        if countedTrack !== video {
            countedTrack?.remove(videoRenderer: frameCounter)
            frameCounter.reset()
            video?.add(videoRenderer: frameCounter)
            countedTrack = video
            watchedVideo = WatchedVideo()
        }
        if watchedTrack !== video { watchedTrack = video }
        confirmWatch()
    }

    /// Four times a second: who is speaking, and how the watched share
    /// decodes.
    private func startTicker() {
        ticker?.cancel()
        ticker = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(250))
                guard let self else { return }
                self.tick()
            }
        }
    }

    private func tick() {
        guard let room else { return }
        if screen.phase != .idle {
            if reconnecting { screen.stop(interrupted: true) }
            else { screen.checkBroadcast() }
        }
        // LiveKit can reconnect without a seat restore or a mic update.
        // Allow its 10s add-track and 5s audio waits before intervening.
        if republishDeadline == nil, room.connectionState == .connected, !micMuted, !applyingMic,
            room.localParticipant.localAudioTracks.isEmpty, microphone?.isMuted == false
        {
            republishDeadline = .now + .seconds(15)
        }
        // There is no failed-republish callback. Retire the old room before
        // retrying so even a late SDK completion cannot add a second sender.
        if republishExpired, !restoring, client.status() == .connected {
            Task { if self.room === room, republishExpired { await recover() } }
        }
        // Desktop can back off for 36 seconds before rejoining. Allow time
        // to republish after that, counting only while we're connected.
        if let watching, !videos.contains(watching), !restoring,
            room.connectionState == .connected, client.status() == .connected
        {
            let since = missingShareSince ?? .now
            missingShareSince = since
            if .now - since >= .seconds(45) { stopWatching() }
        } else {
            missingShareSince = nil
        }
        var heard = Set<Int64>()
        if deafened {
            for participant in room.remoteParticipants.values where participant.isSpeaking {
                if let id = VoiceRules.userId(identity: participant.identity?.stringValue) {
                    heard.insert(id)
                }
            }
        } else {
            let since = ContinuousClock.now - .milliseconds(500)
            for entry in meters.values where entry.meter.heard(since: since) {
                heard.insert(entry.userId)
            }
        }
        if !micMuted && room.localParticipant.isSpeaking { heard.insert(myId) }
        if heard != speaking { speaking = heard }
        let published = !room.localParticipant.trackPublications.isEmpty
        if published != publishing { publishing = published }
        let video = frameCounter.snapshot()
        if let probe = audioProbe, !probe.finished {
            var active = Set<ObjectIdentifier>()
            var received = false
            var expected = false
            if !deafened, room.connectionState == .connected {
                for (publication, wanted) in subscriptions.values where wanted && publication.source == .microphone && !publication.isMuted {
                    expected = true
                    guard let entry = meters[publication.sid.stringValue] else { continue }
                    active.insert(ObjectIdentifier(entry.track))
                    if probe.receivedAudio(entry.track, meter: entry.meter) { received = true }
                }
            }
            probe.checkAudio(active: active, expected: expected, received: received)
        }
        if watching != nil, let probe = videoProbe {
            probe.check(received: frameCounter.received(after: probe.start), video: true)
        }
        if video != watchedVideo { watchedVideo = video }
    }

    func permissionsChanged(_ permissions: ParticipantPermissions, in room: Room) async {
        guard room === self.room else { return }
        let granted = VoiceRules.sources(
            canPublish: permissions.canPublish, publishable: permissions.canPublishSources)
        if !granted.contains(.screenShare) {
            screen.stop(interrupted: true)
            for publication in room.localParticipant.localVideoTracks where publication.source == .screenShareVideo {
                Task { try? await room.localParticipant.unpublish(publication: publication) }
            }
        }
        if !granted.contains(.camera) {
            camera.stop(interrupted: true)
            for publication in room.localParticipant.localVideoTracks where publication.source == .camera {
                Task { try? await room.localParticipant.unpublish(publication: publication) }
            }
        }
        // A restored seat can announce the grant before LiveKit accepts it.
        // Retry a missing publication even when the two grants agree.
        guard granted != sources || (!micMuted && !room.localParticipant.isMicrophoneEnabled()) else { return }
        sources = granted
        updateActivity()
        // The initial grant arrives before the publisher exists. connect()
        // applies it once the new room can actually publish.
        guard channelId != nil, room.connectionState != .connecting else { return }
        await applyMicrophone()
    }

    fileprivate func mediaStateChanged(_ state: ConnectionState, in room: Room) {
        guard self.room === room else { return }
        // The SDK may already be connected again by the time we run.
        if state != .connected { screen.stop(interrupted: true) }
        sync()
    }

    /// LiveKit's session ended without the app leaving. A removal or a
    /// seat taken by another device ends the call here. Otherwise, while the
    /// server still holds the seat, the media reconnects.
    func roomDisconnected(_ room: Room, reason: LiveKitErrorType?) {
        guard room === self.room, channelId != nil else { return }
        let trace = reconnectTrace ?? client.beginVoice(operation: .reconnect, channelId: channelId)
        switch reason {
        case .participantRemoved?: trace?.record(step: .removed)
        case .duplicateIdentity?: trace?.record(step: .replaced)
        case .serverPingTimedOut?, .timedOut?: trace?.record(step: .disconnectTimeout)
        default: trace?.record(step: .disconnected)
        }
        switch reason {
        case .participantRemoved?:
            removedFromVoice()
        case .duplicateIdentity?:
            close()
            InteractionSounds.play(.leave)
            errorMessage = "Voice moved to another device."
        default:
            _ = dropMedia()
            // An in-flight restore rechecks the seat and room on exit.
            if !restoring { scheduleRecovery() }
        }
    }

    private static func message(for error: any Error) -> String {
        if error is RipcordError { return SessionModel.message(for: error) }
        return "Couldn't connect to voice. Try again."
    }
}

/// Forwards the room's events to the model on the main actor. LiveKit holds
/// its delegates weakly; the model holds this.
private final class RoomEvents: NSObject, RoomDelegate, Sendable {
    private weak let model: VoiceModel?

    init(_ model: VoiceModel) {
        self.model = model
    }

    private func changed() {
        Task { @MainActor [model] in model?.sync() }
    }

    /// A full reconnect replaces every remote publication.
    func room(
        _ room: Room, didUpdateConnectionState connectionState: ConnectionState,
        from oldConnectionState: ConnectionState
    ) {
        Task { @MainActor [model] in model?.mediaStateChanged(connectionState, in: room) }
    }
    func room(_ room: Room, participantDidConnect participant: RemoteParticipant) { changed() }
    func room(_ room: Room, participantDidDisconnect participant: RemoteParticipant) { changed() }
    func room(
        _ room: Room, participant: LocalParticipant, didPublishTrack publication: LocalTrackPublication
    ) {
        guard publication.source == .microphone else { return }
        Task { @MainActor [model] in await model?.microphonePublished(in: room) }
    }
    func room(
        _ room: Room, participant: RemoteParticipant, didPublishTrack publication: RemoteTrackPublication
    ) { changed() }
    func room(
        _ room: Room, participant: RemoteParticipant,
        didUnpublishTrack publication: RemoteTrackPublication
    ) { changed() }
    func room(
        _ room: Room, participant: RemoteParticipant,
        didSubscribeTrack publication: RemoteTrackPublication
    ) { changed() }
    func room(
        _ room: Room, participant: RemoteParticipant,
        didUnsubscribeTrack publication: RemoteTrackPublication
    ) { changed() }
    func room(
        _ room: Room, participant: Participant, trackPublication: TrackPublication,
        didUpdateIsMuted isMuted: Bool
    ) { changed() }

    func room(
        _ room: Room, participant: Participant, didUpdatePermissions permissions: ParticipantPermissions
    ) {
        guard participant is LocalParticipant else { return }
        Task { @MainActor [model] in await model?.permissionsChanged(permissions, in: room) }
    }

    func room(_ room: Room, didDisconnectWithError error: LiveKitError?) {
        let reason = error?.type
        Task { @MainActor [model] in model?.roomDisconnected(room, reason: reason) }
    }
}

/// A decoder can synthesize silence. Require fresh packets and PCM from
/// the same microphone, and forget both while muted or disconnected.
@MainActor
private final class PlaybackProbe {
    let trace: VoiceTrace?
    let start = ContinuousClock.now
    private var deadline: ContinuousClock.Instant?
    private var subscribedOnce = false
    private var timedOut = false
    private(set) var finished = false
    private var baselines: [ObjectIdentifier: (packets: UInt64, start: ContinuousClock.Instant)] = [:]

    init(_ trace: VoiceTrace?) { self.trace = trace }
    func expectMedia() {
        if deadline == nil { deadline = .now + .seconds(10) }
    }
    func failedSubscription() {
        trace?.record(step: .subscribeFailed)
        trace?.retry()
    }
    func subscribed() {
        guard !subscribedOnce else { return }
        subscribedOnce = true
        trace?.record(step: .subscribed)
    }
    func receivedAudio(_ track: RemoteAudioTrack, meter: LevelMeter) -> Bool {
        guard let packets = track.statistics?.inboundRtpStream.first?.packetsReceived else { return false }
        let id = ObjectIdentifier(track)
        guard let baseline = baselines[id], packets >= baseline.packets else {
            baselines[id] = (packets, .now)
            return false
        }
        return packets > baseline.packets && meter.received(after: baseline.start)
    }

    func checkAudio(active: Set<ObjectIdentifier>, expected: Bool, received: Bool) {
        baselines = baselines.filter { active.contains($0.key) }
        guard expected else { deadline = nil; return }
        expectMedia()
        check(received: received, video: false)
    }

    func check(received: Bool, video: Bool) {
        guard !finished, let deadline else { return }
        if !video, subscribedOnce, received || .now >= deadline {
            let audio = AudioManager.shared
            guard audio.isManualRenderingMode || (audio.isEngineRunning && !AVAudioSession.sharedInstance().currentRoute.outputs.isEmpty) else {
                if !timedOut {
                    trace?.record(step: .outputUnavailable)
                    timedOut = true
                }
                return
            }
        }
        if received {
            trace?.record(step: video ? .firstVideo : .firstAudio)
            if !video { trace?.record(step: .playing) }
            finished = true
        } else if !timedOut, .now >= deadline {
            trace?.record(step: subscribedOnce ? (video ? .noVideo : .noAudio) : .subscribeFailed)
            timedOut = true
        }
    }
}

/// Notes when a remote microphone last carried sound, from the decoded
/// audio, so a speaking indicator means the audio arrived.
private final class LevelMeter: NSObject, AudioRenderer, Sendable {
    private let lastHeard = OSAllocatedUnfairLock<ContinuousClock.Instant?>(initialState: nil)
    private let decoded = OSAllocatedUnfairLock<ContinuousClock.Instant?>(initialState: nil)
    func received(after start: ContinuousClock.Instant) -> Bool {
        decoded.withLock { $0.map { $0 > start } ?? false }
    }

    func render(pcmBuffer: AVAudioPCMBuffer) {
        guard pcmBuffer.frameLength > 0 else { return }
        let now = ContinuousClock.now
        decoded.withLock { $0 = now }
        // About -40 dBFS.
        guard Self.peak(of: pcmBuffer) > 0.01 else { return }
        lastHeard.withLock { $0 = now }
    }

    func heard(since: ContinuousClock.Instant) -> Bool {
        lastHeard.withLock { $0.map { $0 >= since } ?? false }
    }

    private static func peak(of buffer: AVAudioPCMBuffer) -> Float {
        let frames = Int(buffer.frameLength)
        var peak: Float = 0
        if let channels = buffer.floatChannelData {
            for index in 0..<frames { peak = max(peak, abs(channels[0][index])) }
        } else if let channels = buffer.int16ChannelData {
            for index in 0..<frames { peak = max(peak, abs(Float(channels[0][index])) / 32768) }
        }
        return peak
    }
}

/// Counts the watched share's decoded frames and notes their size.
private final class FrameCounter: NSObject, VideoRenderer, Sendable {
    private let state = OSAllocatedUnfairLock(initialState: VoiceModel.WatchedVideo())
    private let decoded = OSAllocatedUnfairLock<ContinuousClock.Instant?>(initialState: nil)

    func received(after start: ContinuousClock.Instant) -> Bool {
        decoded.withLock { $0.map { $0 > start } ?? false }
    }

    @MainActor var isAdaptiveStreamEnabled: Bool { false }
    @MainActor var adaptiveStreamSize: CGSize { .zero }

    func render(frame: VideoFrame) {
        decoded.withLock { $0 = .now }
        let dimensions = frame.dimensions
        state.withLock {
            $0.frames += 1
            $0.width = dimensions.width
            $0.height = dimensions.height
        }
    }

    func reset() {
        decoded.withLock { $0 = nil }
        state.withLock { $0 = VoiceModel.WatchedVideo() }
    }

    func snapshot() -> VoiceModel.WatchedVideo {
        state.withLock { $0 }
    }
}
