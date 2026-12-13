import ActivityKit

struct VoiceAttributes: ActivityAttributes {
    struct ContentState: Codable, Hashable {
        let channel: String
        let reconnecting: Bool
        let muted: Bool
    }
}
