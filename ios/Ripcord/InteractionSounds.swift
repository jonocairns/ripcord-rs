import AVFoundation
import LiveKit

@MainActor
enum InteractionSounds {
    nonisolated static let enabledKey = "soundEffects"
    nonisolated static var enabled: Bool { UserDefaults.standard.object(forKey: enabledKey) as? Bool ?? true }

    private static let players = CuePlayers()
    private static var rooms: Set<ObjectIdentifier> = []
    static var onPlay: ((Sound) -> Void)?
    static var onFinish: (@MainActor @Sendable (Sound, Bool) -> Void)?

    static func warmJoin() {
        if enabled { players.warmJoin() }
    }

    static func stop() { players.stop() }

    // Drain queued ambient changes before LiveKit can take the session. A
    // previous room can still be disconnecting when the next one starts.
    static func willConnect(_ room: Room) async {
        rooms.insert(ObjectIdentifier(room))
        await players.drain()
    }

    static func disconnected(_ room: Room) {
        rooms.remove(ObjectIdentifier(room))
    }

    #if DEBUG
        static func isPlaying(_ sound: Sound) -> Bool { players.isPlaying(sound) }
    #endif

    static func play(_ sound: Sound, changingMicrophone: Bool = false) {
        guard enabled else { return }
        onPlay?(sound)
        players.play(sound, outsideCall: rooms.isEmpty, changingMicrophone: changingMicrophone, completion: onFinish)
    }
}

/// Audio session activation and decoding can block. Confine the players to
/// one queue, including the callbacks that return them to the idle cache.
nonisolated private final class CuePlayers: NSObject, AVAudioPlayerDelegate, @unchecked Sendable {
    typealias Completion = @MainActor @Sendable (Sound, Bool) -> Void
    private let queue = DispatchQueue(label: "nz.ripcord.cues", qos: .userInitiated)
    private var idle: [Sound: AVAudioPlayer] = [:]
    private var active: [ObjectIdentifier: (Sound, AVAudioPlayer, Completion?)] = [:]
    private var playbackSession: SessionRequirementHandle?
    private var callSession: SessionRequirementHandle?
    private var restoreAmbientWhenIdle = false

    override init() {
        super.init()
        NotificationCenter.default.addObserver(
            self, selector: #selector(interrupted), name: AVAudioSession.interruptionNotification, object: nil)
    }

    // AVAudioPlayer doesn't send didFinishPlaying after an interruption.
    @objc private func interrupted(_ note: Notification) {
        let type = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
        guard type == AVAudioSession.InterruptionType.began.rawValue else { return }
        stop()
    }

    func stop() {
        queue.async { [self] in
            for (id, (_, player, _)) in active {
                player.stop()
                finish(id, false)
            }
        }
    }

    func drain() async {
        await withCheckedContinuation { done in
            queue.async { [self] in
                restoreAmbientWhenIdle = false
                done.resume()
            }
        }
    }

    func warmJoin() {
        // Decode ahead of the tap, without activating audio on sign-in.
        queue.async { [self] in idle[.join] = makePlayer(.join) }
    }

    #if DEBUG
        func isPlaying(_ sound: Sound) -> Bool {
            queue.sync { active.values.contains { $0.0 == sound && $0.1.isPlaying } }
        }
    #endif

    private func makePlayer(_ sound: Sound) -> AVAudioPlayer? {
        let player = try? AVAudioPlayer(data: soundData(sound: sound))
        player?.volume = 0.8
        player?.delegate = self
        return player
    }

    // LiveKit deactivates its session but leaves the category behind. A
    // rapid Leave can also overlap a cue that still holds a call requirement.
    private func restoreAmbient() -> Bool {
        restoreAmbientWhenIdle = false
        guard !AudioManager.shared.isEngineRunning else { return false }
        playbackSession = nil
        callSession = nil
        do {
            try AVAudioSession.sharedInstance().setCategory(.ambient, mode: .default)
            return true
        } catch { return false }
    }

    func play(_ sound: Sound, outsideCall: Bool, changingMicrophone: Bool, completion: Completion?) {
        queue.async { [self] in
            guard InteractionSounds.enabled, let player = idle.removeValue(forKey: sound) ?? makePlayer(sound) else { return }
            if outsideCall {
                let session = AVAudioSession.sharedInstance()
                if session.category != .ambient {
                    let callRoute = session.currentRoute.outputs.contains {
                        $0.portType == .builtInReceiver || $0.portType == .bluetoothHFP
                    }
                    // Don't move the tail of a private call cue onto speaker.
                    // A new room cancels the deferred change in drain().
                    if callRoute, !active.isEmpty {
                        restoreAmbientWhenIdle = true
                        return
                    }
                    guard restoreAmbient() else { return }
                    // An inactive call route can persist until we change the
                    // category. Only play this transition on a headset.
                    if callRoute {
                        guard player.prepareToPlay() else { return }
                        let outputs = session.currentRoute.outputs.map(\.portType)
                        let headphones: [AVAudioSession.Port] = [.headphones, .bluetoothA2DP, .bluetoothLE]
                        guard !outputs.isEmpty, outputs.allSatisfy(headphones.contains) else { return }
                    }
                }
            }
            // Playback alone lets LiveKit switch categories mid-clip when the
            // engine stops. Keep the call category even if Join is still playing.
            // This configures the session without keeping the mic input open.
            if !outsideCall, changingMicrophone, callSession == nil {
                callSession = try? AudioManager.shared.acquireSessionRequirement(.playbackAndRecording)
            }
            if !outsideCall, callSession == nil, playbackSession == nil,
                [.join, .leave, .mute, .unmute, .deafen, .undeafen].contains(sound)
            {
                playbackSession = try? AudioManager.shared.acquireSessionRequirement(.playbackOnly)
            }
            let id = ObjectIdentifier(player)
            active[id] = (sound, player, completion)
            player.currentTime = 0
            guard player.play() else { finish(id, false); return }
            if sound == .join {
                for cue in [Sound.mute, .unmute, .deafen, .undeafen, .leave] {
                    if idle[cue] == nil { idle[cue] = makePlayer(cue) }
                    idle[cue]?.prepareToPlay()
                }
            }
        }
    }

    func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully flag: Bool) {
        let id = ObjectIdentifier(player)
        queue.async { [self] in finish(id, flag) }
    }

    func audioPlayerDecodeErrorDidOccur(_ player: AVAudioPlayer, error: Error?) {
        audioPlayerDidFinishPlaying(player, successfully: false)
    }

    private func finish(_ id: ObjectIdentifier, _ success: Bool) {
        guard let (sound, player, completion) = active.removeValue(forKey: id) else { return }
        if success { idle[sound] = player }
        if active.isEmpty {
            playbackSession = nil
            callSession = nil
            if restoreAmbientWhenIdle { _ = restoreAmbient() }
        }
        if let completion {
            Task { @MainActor in completion(sound, success) }
        }
    }
}
