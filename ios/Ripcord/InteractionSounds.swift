import AVFoundation

/// Leave audio session configuration and routing to LiveKit during calls.
@MainActor
enum InteractionSounds {
    private static var players: [Sound: AVAudioPlayer] = [:]
    /// Lets tests see each cue as it plays.
    static var onPlay: ((Sound) -> Void)?

    static func play(_ sound: Sound) {
        onPlay?(sound)
        if players[sound] == nil {
            players[sound] = try? AVAudioPlayer(data: soundData(sound: sound))
        }
        guard let player = players[sound] else { return }
        player.volume = 0.8
        player.currentTime = 0
        player.play()
    }
}
