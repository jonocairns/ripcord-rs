import AVFoundation
import Foundation
import LiveKit
import Observation
import os

/// The voice call: the seat on the Ripcord server and the LiveKit room that
/// carries its media.
///
/// iOS publishes only the microphone, and only when the token allows it. It
/// subscribes to every microphone unless deafened, and to one watched screen
/// share with its audio. After the Ripcord connection comes back (its
/// generation changes), it takes back its seat with `voice.restoreOrJoin`
/// and keeps the room, whose media never stopped.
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
    /// The channel being joined.
    private(set) var joiningChannel: Int64?
    /// What the token lets this user publish.
    private(set) var sources: [VoiceSource] = []
    /// Whether the user muted, apart from deafening.
    private(set) var muteIntent = false
    private(set) var deafened = false
    /// Users heard in the last half second. While deafened nothing is
    /// heard, so it shows who LiveKit says is speaking instead.
    private(set) var speaking: Set<Int64> = []
    /// Users whose screen share is published and unmuted.
    private(set) var sharers: [Int64] = []
    private(set) var watching: Int64?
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
    /// The client generation the seat was last taken at.
    @ObservationIgnored private var generation: UInt64 = 0
    @ObservationIgnored private var restoring = false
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
    func join(_ channelId: Int64) async {
        guard joiningChannel == nil, self.channelId != channelId else { return }
        joiningChannel = channelId
        defer { joiningChannel = nil }
        errorMessage = nil
        if self.channelId != nil { await disconnect() }
        do {
            let joined = try await client.voiceJoin(
                channelId: channelId, micMuted: muteIntent || deafened, soundMuted: deafened)
            try await connect(joined)
        } catch {
            log.error("joining voice failed: \(String(describing: error))")
            errorMessage = Self.message(for: error)
            await disconnect()
            try? await client.voiceLeave()
        }
    }

    /// Ends the call: the media stops first, then the seat.
    func leave() async {
        guard channelId != nil || room != nil else { return }
        await disconnect()
        do {
            try await client.voiceLeave()
        } catch {
            log.error("leaving voice failed: \(String(describing: error))")
        }
    }

    /// Leaves on sign-out, so others do not see the seat for its grace
    /// period. Waits at most a second for the server.
    func leaveForSignOut() async {
        guard channelId != nil else { return }
        let room = dropMedia()
        channelId = nil
        sources = []
        Task { await room?.disconnect() }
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
        let room = dropMedia()
        channelId = nil
        sources = []
        Task { await room?.disconnect() }
    }

    /// Mutes or unmutes. Unmuting while deafened undeafens too.
    func toggleMute() {
        guard channelId != nil, canSpeak else { return }
        if deafened && micMuted {
            deafened = false
            muteIntent = false
            sync()
        } else {
            muteIntent.toggle()
        }
        Task { await applyMicrophone() }
    }

    /// Deafening stops all incoming audio and the microphone.
    func toggleDeafen() {
        guard channelId != nil else { return }
        deafened.toggle()
        sync()
        Task { await applyMicrophone() }
    }

    func watch(_ userId: Int64) {
        watching = userId
        sync()
    }

    func stopWatching() {
        watching = nil
        sync()
    }

    /// Takes the seat back after the Ripcord connection reconnected, and the
    /// media back after LiveKit's session ended while the seat lasted.
    func connectionChanged(_ status: ConnectionStatus) {
        guard status == .connected, channelId != nil, !restoring else { return }
        let current = client.generation()
        guard current != generation || room == nil else { return }
        generation = current
        Task { await recover() }
    }

    /// Takes back the seat with `voice.restoreOrJoin`. A restored seat keeps
    /// its room. A new seat, after a server restart or a long time away,
    /// comes with a new token the old room cannot use, so the media
    /// reconnects with it. Mute and deafen carry over.
    private func recover() async {
        guard let channelId, !restoring else { return }
        restoring = true
        defer { restoring = false }
        do {
            let joined = try await client.voiceRestoreOrJoin(
                channelId: channelId, micMuted: micMuted, soundMuted: deafened)
            guard self.channelId == channelId else { return }
            log.info("took the voice seat back (restored: \(joined.restored))")
            if joined.restored, room != nil {
                sources = joined.sources
                await applyMicrophone()
            } else {
                await dropMedia()?.disconnect()
                try await connect(joined)
            }
        } catch RipcordError.Network, RipcordError.Closed {
            // The connection dropped again; try after the next reconnect.
            generation = 0
        } catch {
            log.error("restoring the voice seat failed: \(String(describing: error))")
            errorMessage = Self.message(for: error)
            await disconnect()
            try? await client.voiceLeave()
        }
    }

    // MARK: Media

    /// The audio session for voice chat. On the simulator, with
    /// RIPCORD_SYNTHETIC_AUDIO=1, a tone replaces the host's audio devices.
    private static let audioPrepared: Bool = {
        #if DEBUG && targetEnvironment(simulator)
            if SyntheticAudio.enableIfRequested() { return true }
        #endif
        AudioManager.shared.sessionConfiguration = AudioSessionConfiguration(
            category: .playAndRecord,
            categoryOptions: [.allowBluetoothHFP, .allowBluetoothA2DP, .defaultToSpeaker],
            mode: .voiceChat)
        // The default (voice processing) keeps the input open while muted,
        // so iOS would show the microphone in use. Restarting the engine
        // without input closes it.
        do {
            try AudioManager.shared.set(microphoneMuteMode: .restart)
        } catch {
            Logger(subsystem: "nz.ripcord", category: "voice")
                .error("setting the mute mode failed: \(String(describing: error))")
        }
        return true
    }()

    private func connect(_ joined: VoiceJoinOutput) async throws {
        _ = Self.audioPrepared
        guard let url = VoiceRules.livekitURL(serverURL) else {
            throw RipcordError.Network(message: "no LiveKit URL for \(serverURL)")
        }
        let events = RoomEvents(self)
        // livekit-server 1.14.0 refuses one peer connection's offers on a
        // host with many interfaces, as the desktop app found.
        let room = Room(
            delegate: events,
            connectOptions: ConnectOptions(autoSubscribe: false),
            roomOptions: RoomOptions(
                dataStreamOptions: DataStreamOptions(), singlePeerConnection: false))
        self.room = room
        self.events = events
        sources = joined.sources
        generation = client.generation()
        try await room.connect(url: url, token: joined.token)
        // Left while connecting.
        guard self.room === room else { return }
        channelId = joined.channelId
        startTicker()
        sync()
        await applyMicrophone()
    }

    /// Stops the media, then clears the call's state.
    private func disconnect() async {
        await dropMedia()?.disconnect()
        channelId = nil
        sources = []
    }

    /// Detaches the room and what was decoded from it, keeping the seat's
    /// channel, the sources, and mute and deafen. Returns the room to close.
    private func dropMedia() -> Room? {
        let room = room
        self.room = nil
        events = nil
        ticker?.cancel()
        ticker = nil
        for entry in meters.values { entry.track.remove(audioRenderer: entry.meter) }
        meters = [:]
        countedTrack?.remove(videoRenderer: frameCounter)
        countedTrack = nil
        subscriptions = [:]
        speaking = []
        sharers = []
        publishing = false
        watching = nil
        watchedTrack = nil
        watchedVideo = WatchedVideo()
        return room
    }

    /// Publishes, mutes, or unpublishes the microphone as the intent and
    /// the token allow, then tells the server.
    private func applyMicrophone() async {
        guard let room else { return }
        let local = room.localParticipant
        do {
            if canSpeak {
                _ = try await local.setMicrophone(enabled: !micMuted)
            } else if let mic = local.trackPublications.values.first(where: {
                $0.source == .microphone
            }) as? LocalTrackPublication {
                try await local.unpublish(publication: mic)
            }
        } catch {
            log.error("updating the microphone failed: \(String(describing: error))")
            errorMessage = "Couldn't use the microphone."
        }
        do {
            _ = try await client.voiceUpdateState(micMuted: micMuted, soundMuted: deafened)
        } catch {
            log.error("reporting the voice state failed: \(String(describing: error))")
        }
    }

    /// Reads the room again: who shares, what to subscribe to, and the
    /// meters and frame counter on what arrives.
    fileprivate func sync() {
        guard let room, channelId != nil else { return }
        var remotes: [(userId: Int64, publication: RemoteTrackPublication)] = []
        for participant in room.remoteParticipants.values {
            guard let userId = VoiceRules.userId(identity: participant.identity?.stringValue)
            else { continue }
            for case let publication as RemoteTrackPublication in participant.trackPublications.values {
                remotes.append((userId: userId, publication: publication))
            }
        }

        let live = Set(
            remotes.filter { $0.publication.source == .screenShareVideo && !$0.publication.isMuted }
                .map(\.userId)
        ).sorted()
        if live != sharers { sharers = live }
        // A share that stops, or mutes, is no longer watched.
        if let watching, !live.contains(watching) { self.watching = nil }

        var wanted: [ObjectIdentifier: (publication: RemoteTrackPublication, wanted: Bool)] = [:]
        var microphones: [String: (userId: Int64, track: RemoteAudioTrack)] = [:]
        var screen: RemoteVideoTrack?
        for (userId, publication) in remotes {
            let feed: VoiceRules.Feed =
                switch publication.source {
                case .microphone: .microphone
                case .screenShareVideo: .screen
                case .screenShareAudio: .screenAudio
                default: .other
                }
            let want = VoiceRules.subscribe(
                feed, of: userId, watching: watching, deafened: deafened, muted: publication.isMuted)
            let sid = publication.sid.stringValue
            let key = ObjectIdentifier(publication)
            wanted[key] = (publication, want)
            if subscriptions[key]?.wanted != want {
                Task { [weak self] in
                    do {
                        try await publication.set(subscribed: want)
                    } catch {
                        // Asked again at the next sync.
                        self?.subscriptions[key] = nil
                    }
                }
            }
            guard want else { continue }
            if feed == .microphone, let track = publication.track as? RemoteAudioTrack {
                microphones[sid] = (userId, track)
            }
            if feed == .screen, let track = publication.track as? RemoteVideoTrack {
                screen = track
            }
        }
        subscriptions = wanted

        for (sid, entry) in meters where microphones[sid]?.track !== entry.track {
            entry.track.remove(audioRenderer: entry.meter)
            meters[sid] = nil
        }
        for (sid, mic) in microphones where meters[sid] == nil {
            let meter = LevelMeter()
            mic.track.add(audioRenderer: meter)
            meters[sid] = (mic.userId, mic.track, meter)
        }

        if countedTrack !== screen {
            countedTrack?.remove(videoRenderer: frameCounter)
            frameCounter.reset()
            screen?.add(videoRenderer: frameCounter)
            countedTrack = screen
            watchedVideo = WatchedVideo()
        }
        if watchedTrack !== screen { watchedTrack = screen }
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
        if video != watchedVideo { watchedVideo = video }
    }

    fileprivate func permissionsChanged(_ permissions: ParticipantPermissions) {
        let granted = VoiceRules.sources(
            canPublish: permissions.canPublish, publishable: permissions.canPublishSources)
        guard granted != sources else { return }
        sources = granted
        Task { await applyMicrophone() }
    }

    /// LiveKit's session ended without the app leaving. A removal or a
    /// seat taken by another device ends the call here. Otherwise, while the
    /// server still holds the seat, the media reconnects.
    fileprivate func roomDisconnected(_ room: Room, reason: LiveKitErrorType?) {
        guard room === self.room, let channelId else { return }
        log.info("LiveKit disconnected: \(String(describing: reason))")
        _ = dropMedia()
        // A restore under way reconnects the media itself.
        if restoring { return }
        let seatHeld = client.state().voice.contains {
            $0.userId == myId && $0.channelId == channelId
        }
        switch reason {
        case .participantRemoved?, .duplicateIdentity?:
            // The server ended the seat, or another device holds it now.
            self.channelId = nil
            sources = []
            errorMessage =
                reason == .duplicateIdentity
                ? "Voice moved to another device." : "You were removed from voice."
        default:
            if seatHeld {
                Task { await recover() }
            } else {
                self.channelId = nil
                sources = []
                errorMessage = "Voice disconnected."
            }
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
    ) { changed() }
    func room(_ room: Room, participantDidConnect participant: RemoteParticipant) { changed() }
    func room(_ room: Room, participantDidDisconnect participant: RemoteParticipant) { changed() }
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
        Task { @MainActor [model] in model?.permissionsChanged(permissions) }
    }

    func room(_ room: Room, didDisconnectWithError error: LiveKitError?) {
        let reason = error?.type
        Task { @MainActor [model] in model?.roomDisconnected(room, reason: reason) }
    }
}

/// Notes when a remote microphone last carried sound, from the decoded
/// audio, so a speaking indicator means the audio arrived.
private final class LevelMeter: NSObject, AudioRenderer, Sendable {
    private let lastHeard = OSAllocatedUnfairLock<ContinuousClock.Instant?>(initialState: nil)

    func render(pcmBuffer: AVAudioPCMBuffer) {
        // About -40 dBFS.
        guard Self.peak(of: pcmBuffer) > 0.01 else { return }
        let now = ContinuousClock.now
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

    @MainActor var isAdaptiveStreamEnabled: Bool { false }
    @MainActor var adaptiveStreamSize: CGSize { .zero }

    func render(frame: VideoFrame) {
        let dimensions = frame.dimensions
        state.withLock {
            $0.frames += 1
            $0.width = dimensions.width
            $0.height = dimensions.height
        }
    }

    func reset() {
        state.withLock { $0 = VoiceModel.WatchedVideo() }
    }

    func snapshot() -> VoiceModel.WatchedVideo {
        state.withLock { $0 }
    }
}
