import Foundation

/// One emoji's reactions on a message, shown as a chip.
struct ReactionChip: Equatable {
    /// A Unicode emoji, `<:name:emojiId>` for a custom one, or `:name:` for
    /// a custom one since deleted.
    let emoji: String
    let count: Int
    /// Whether the signed-in user is one of them.
    let reacted: Bool

    enum Action { case toggle, withdraw }

    /// In a pair a stale tap on my reaction must never add it back, even
    /// when the other person's block is private and I appear able to react.
    func action(in destination: ChatDestination, canReact: Bool, canRetract: @autoclosure () -> Bool) -> Action? {
        if reacted, case .peer = destination {
            return canReact || canRetract() ? .withdraw : nil
        }
        return canReact ? .toggle : nil
    }

    /// A message's reactions grouped by emoji, in the order each emoji was
    /// first used, as desktop shows them.
    static func chips(_ reactions: [Reaction], me: Int64?) -> [ReactionChip] {
        var chips: [ReactionChip] = []
        for reaction in reactions {
            let mine = reaction.userId == me
            if let index = chips.firstIndex(where: { $0.emoji == reaction.emoji }) {
                let chip = chips[index]
                chips[index] = ReactionChip(
                    emoji: chip.emoji, count: chip.count + 1, reacted: chip.reacted || mine)
            } else {
                chips.append(ReactionChip(emoji: reaction.emoji, count: 1, reacted: mine))
            }
        }
        return chips
    }

    /// The custom emoji's name and id, for a `<:name:emojiId>` token.
    var custom: (name: String, id: Int64)? {
        guard let match = emoji.wholeMatch(of: /<:([a-zA-Z0-9_]+):(\d+)>/),
            let id = Int64(match.2)
        else { return nil }
        return (String(match.1), id)
    }

    /// Whether this is a custom emoji since deleted: `:name:` as the server
    /// sends it, or a token whose emoji is not in `emojis`.
    func deleted(emojis: [Int64: Emoji]) -> Bool {
        if let custom { return emojis[custom.id] == nil }
        return emoji.wholeMatch(of: /:[a-zA-Z0-9_]+:/) != nil
    }

    /// What to show when there is no image: the emoji itself, or `:name:`
    /// for a custom one.
    var text: String {
        custom.map { ":\($0.name):" } ?? emoji
    }
}

/// The reactions the picker offers besides the server's custom emoji, as on
/// desktop.
enum QuickReactions {
    static let all = ["👍", "❤️", "😂", "🎉", "😮", "😢", "🔥", "👀"]
}
