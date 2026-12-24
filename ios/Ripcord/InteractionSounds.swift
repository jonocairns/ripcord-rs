import AVFoundation
import LiveKit

@MainActor
enum InteractionSounds {
    private static let players = CuePlayers()
    static var onPlay: ((Sound) -> Void)?
    static var onFinish: (@MainActor @Sendable (Sound, Bool) -> Void)?

    static func warmJoin() { players.warmJoin() }

    static func play(_ sound: Sound) {
        onPlay?(sound)
        players.play(sound, completion: onFinish)
    }
}

/// Audio session activation and decoding can block. Confine the players to
/// one queue, including the callbacks that return them to the idle cache.
nonisolated private final class CuePlayers: NSObject, AVAudioPlayerDelegate, @unchecked Sendable {
    typealias Completion = @MainActor @Sendable (Sound, Bool) -> Void
    private let queue = DispatchQueue(label: "nz.ripcord.cues", qos: .userInitiated)
    private var idle: [Sound: AVAudioPlayer] = [:]
    private var active: [ObjectIdentifier: (Sound, AVAudioPlayer, Completion?)] = [:]
    private var session: SessionRequirementHandle?

    override init() {
        super.init()
        NotificationCenter.default.addObserver(
            self, selector: #selector(interrupted), name: AVAudioSession.interruptionNotification, object: nil)
    }

    // AVAudioPlayer doesn't send didFinishPlaying after an interruption.
    @objc private func interrupted(_ note: Notification) {
        let type = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
        guard type == AVAudioSession.InterruptionType.began.rawValue else { return }
        queue.async { [self] in
            for id in active.keys { finish(id, false) }
        }
    }

    func warmJoin() {
        // Decode ahead of the tap, without activating audio on sign-in.
        queue.async { [self] in idle[.join] = makePlayer(.join) }
    }

    private func makePlayer(_ sound: Sound) -> AVAudioPlayer? {
        let player = try? AVAudioPlayer(data: soundData(sound: sound))
        player?.volume = 0.8
        player?.delegate = self
        return player
    }

    func play(_ sound: Sound, completion: Completion?) {
        queue.async { [self] in
            guard let player = idle.removeValue(forKey: sound) ?? makePlayer(sound) else { return }
            // A restart without microphone input must not deactivate the
            // session under a clip. Never request recording for a cue.
            if session == nil, [.join, .leave, .mute, .unmute, .deafen, .undeafen].contains(sound) {
                session = try? AudioManager.shared.acquireSessionRequirement(.playbackOnly)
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
        if active.isEmpty { session = nil }
        if let completion {
            Task { @MainActor in completion(sound, success) }
        }
    }
}
