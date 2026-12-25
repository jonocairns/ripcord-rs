import AVFAudio
import Foundation

/// The voice decisions that are the app's own, kept apart from LiveKit so
/// they can be tested without a call.
enum VoiceRules {
    /// The subscription and the server's video poll can arrive in either
    /// order. Only an explicit watch, not a track replacement, starts a cue.
    struct PendingWatch {
        var publisher: Int64?

        mutating func confirm(subscribed: Bool, sharing: Bool) -> Int64? {
            guard subscribed, sharing else { return nil }
            defer { publisher = nil }
            return publisher
        }
    }

    /// What a remote publication carries, as far as subscribing goes.
    enum Feed {
        case microphone
        case screen
        case screenAudio
        case camera
        case other
    }

    struct Video: Hashable {
        let userId: Int64
        let feed: Feed
    }

    /// Whether the token lets the user publish their microphone. There is no
    /// global Speak permission: the server leaves the microphone out of the
    /// token's sources for listen-only users.
    static func canSpeak(_ sources: [VoiceSource]) -> Bool {
        sources.contains(.microphone)
    }

    /// The sources LiveKit's live grant allows, after an admin change.
    /// `publishable` holds LiveKit's source numbers; LiveKit reads an empty
    /// list with `canPublish` as every source.
    static func sources(canPublish: Bool, publishable: Set<Int>) -> [VoiceSource] {
        guard canPublish else { return [] }
        let all: [(Int, VoiceSource)] = [
            (1, .camera), (2, .microphone), (3, .screenShare), (4, .screenShareAudio),
        ]
        return all.filter { publishable.isEmpty || publishable.contains($0.0) }.map(\.1)
    }

    /// Whether the microphone sends: deafening and listen-only both stop it.
    static func micMuted(intent: Bool, deafened: Bool, canSpeak: Bool) -> Bool {
        intent || deafened || !canSpeak
    }

    /// Only offer a switch between the two built-in outputs. Leave other
    /// routes (including a transition with no output) to iOS.
    static func speakerOn(hasReceiver: Bool, outputs: [AVAudioSession.Port]) -> Bool? {
        guard hasReceiver, outputs.count == 1 else { return nil }
        switch outputs[0] {
        case .builtInSpeaker: return true
        case .builtInReceiver: return false
        default: return nil
        }
    }

    /// Keep audio subscribed while deafened so undeafening doesn't have to
    /// negotiate new receivers. A muted screen is not a live share.
    static func subscribe(
        _ feed: Feed, of userId: Int64, watching: Video?, muted: Bool
    ) -> Bool {
        switch feed {
        case .microphone: true
        case .screen, .camera: watching == Video(userId: userId, feed: feed) && !muted
        case .screenAudio: watching == Video(userId: userId, feed: .screen)
        case .other: false
        }
    }

    /// The LiveKit URL for a Ripcord server: its own origin, where it
    /// proxies LiveKit's signalling over WSS.
    static func livekitURL(_ serverURL: String) -> String? {
        signalOrigin(address: serverURL)
    }

    /// The Ripcord user behind a LiveKit identity, `user-<id>`.
    static func userId(identity: String?) -> Int64? {
        guard let identity, identity.hasPrefix("user-") else { return nil }
        return Int64(identity.dropFirst(5))
    }
}
