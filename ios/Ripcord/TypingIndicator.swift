import Foundation

/// Who is typing in the open channel, from its `message.typing` events.
/// Each member shows for `shown` after their latest signal, as on desktop,
/// and goes once their message arrives.
struct TypingIndicator: Equatable {
    static let shown: TimeInterval = 8

    /// When each member last signalled.
    private(set) var signals: [Int64: Date] = [:]

    mutating func signalled(_ userId: Int64, at date: Date) {
        signals[userId] = date
    }

    mutating func stopped(_ userId: Int64) {
        signals[userId] = nil
    }

    /// Forgets the members who have not signalled for `shown`.
    mutating func expire(now: Date) {
        signals = signals.filter { now.timeIntervalSince($0.value) < Self.shown }
    }

    /// "Sam is typing…" for the members still shown, or nil. Unknown members
    /// are left out.
    func line(names: [Int64: String], now: Date) -> String? {
        let typing = signals.filter { now.timeIntervalSince($0.value) < Self.shown }
            .compactMap { names[$0.key] }.sorted()
        switch typing.count {
        case 0: return nil
        case 1: return "\(typing[0]) is typing…"
        case 2: return "\(typing[0]) and \(typing[1]) are typing…"
        default: return "Several people are typing…"
        }
    }
}
