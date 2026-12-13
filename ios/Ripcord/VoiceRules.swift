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
        case other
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

    /// Whether to subscribe to a remote publication: everyone's microphone
    /// unless deafened, and only the watched user's live screen with its
    /// audio. A share that is published but muted is not sharing.
    static func subscribe(
        _ feed: Feed, of userId: Int64, watching: Int64?, deafened: Bool, muted: Bool
    ) -> Bool {
        switch feed {
        case .microphone: !deafened
        case .screen: watching == userId && !muted
        case .screenAudio: watching == userId && !deafened
        case .other: false
        }
    }

    /// The LiveKit URL for a Ripcord server: its own origin, where it
    /// proxies LiveKit's signalling, with `ws` or `wss`.
    static func livekitURL(_ serverURL: String) -> String? {
        guard var components = URLComponents(string: serverURL) else { return nil }
        switch components.scheme {
        case "http": components.scheme = "ws"
        case "https": components.scheme = "wss"
        default: return nil
        }
        components.path = ""
        return components.string
    }

    /// The Ripcord user behind a LiveKit identity, `user-<id>`.
    static func userId(identity: String?) -> Int64? {
        guard let identity, identity.hasPrefix("user-") else { return nil }
        return Int64(identity.dropFirst(5))
    }
}
