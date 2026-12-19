import SwiftUI

/// A channel's loaded history, oldest first: pages from `messages.list`
/// merged with the live message events.
///
/// Message ids grow with time, so the list stays sorted by id. It holds one
/// contiguous run of history, from its oldest loaded message to the newest.
struct MessageList: Equatable {
    private(set) var messages: [Message] = []
    /// Where the next older page starts; nil once the channel's first message
    /// is loaded.
    private(set) var olderCursor: String?
    /// Whether the newest page has arrived once.
    private(set) var loaded = false
    /// The events applied since a reload asked for the newest page, which
    /// the page may predate; nil when no reload is in flight.
    private var sinceReload: [MessageEvent]?
    /// Whether the reload in flight drops the older loaded history.
    private var startingOver = false

    var hasOlder: Bool { olderCursor != nil }

    /// Call before asking for the newest page to reload, so the events
    /// that arrive meanwhile apply again over the page. `startingOver`
    /// drops the older loaded history when the page arrives, as when its
    /// attachment links stopped working.
    mutating func reloadStarted(startingOver: Bool = false) {
        sinceReload = []
        self.startingOver = startingOver
    }

    mutating func reloadFailed() {
        sinceReload = nil
        startingOver = false
    }

    /// Merges the channel's newest page, when the channel opens and again
    /// after missing events. The page replaces what the list held in its
    /// range, so messages deleted or edited meanwhile catch up. Older loaded
    /// history stays when it holds the page's oldest message, so nothing is
    /// missing between them. Drop any tail deleted while offline and replay
    /// live events since `reloadStarted`, since the page may predate them.
    /// Edits and deletions older than the page catch up when the chat reopens.
    mutating func mergeNewest(_ page: MessagePage) {
        let replay = sinceReload ?? []
        sinceReload = nil
        let keepOlder = !startingOver
        startingOver = false
        let fresh = Array(page.messages.reversed())
        if let oldest = fresh.first?.id {
            var older: [Message] = []
            if page.nextCursor == nil {
                olderCursor = nil
            } else if keepOlder, loaded, messages.contains(where: { $0.id == oldest }) {
                older = messages.filter { $0.id < oldest }
            } else {
                // First load, starting over, or more arrived while away
                // than one page holds, which leaves a gap: start over from
                // this page.
                olderCursor = page.nextCursor
            }
            messages = older + fresh
        } else {
            messages = []
            olderCursor = nil
        }
        loaded = true
        for event in replay { apply(event) }
    }

    /// Adds the next older page, from `olderCursor`.
    mutating func prependOlder(_ page: MessagePage) {
        let first = messages.first?.id ?? .max
        messages.insert(contentsOf: page.messages.reversed().filter { $0.id < first }, at: 0)
        olderCursor = page.nextCursor
    }

    /// Applies a live event, or a request's result, for this channel.
    mutating func apply(_ event: MessageEvent) {
        sinceReload?.append(event)
        switch event {
        case .created(let message):
            // The send result can arrive after the live preview update.
            guard !messages.contains(where: { $0.id == message.id }) else { return }
            if !(hasOlder && message.id < messages.first?.id ?? .min) {
                // One older than the loaded history arrives with its page.
                let index = messages.firstIndex { $0.id > message.id } ?? messages.endIndex
                messages.insert(message, at: index)
            }
        case .updated(let message):
            if let index = messages.firstIndex(where: { $0.id == message.id }) {
                messages[index] = message
            }
        case .deleted(let id, _):
            messages.removeAll { $0.id == id }
        case .typing, .historyInvalidated, .lagged:
            break
        }
    }
}

extension Message {
    var date: Date { Date(timeIntervalSince1970: Double(createdAt) / 1000) }
}

/// Message content for display. Content is Markdown with `<@userId>` mention
/// and `<:name:emojiId>` custom emoji tokens.
enum MessageText {
    // Keep the wire identity in the cached text. Two members can share a
    // display name, and plain @names aren't mentions.
    private enum Mention: AttributedStringKey {
        typealias Value = Int64
        static let name = "Ripcord.Mention"
    }

    static func mentions(_ userId: Int64?, in text: AttributedString) -> Bool {
        guard let userId else { return false }
        return text.runs.contains { $0[Mention.self] == userId }
    }

    /// The inline Markdown as an attributed string: emphasis, code, links,
    /// and strikethrough, with line breaks kept. Mentions read as a bold
    /// `@name` and custom emoji as `:name:`, by their current names.
    static func attributed(
        _ content: String, names: [Int64: String], emojis: [Int64: String]
    ) -> AttributedString {
        let markdown = content.replacing(/<:([a-z0-9_]+):(\d+)>/) { match in
            ":\(escaped(Int64(match.2).flatMap { emojis[$0] } ?? String(match.1))):"
        }
        let options = AttributedString.MarkdownParsingOptions(
            interpretedSyntax: .inlineOnlyPreservingWhitespace,
            failurePolicy: .returnPartiallyParsedIfPossible)
        let parsed = (try? AttributedString(markdown: markdown, options: options))
            ?? AttributedString(content)
        // Escaped brackets in legacy messages can look like tokens once
        // Markdown has removed the backslashes. Only expand wire tokens.
        let pattern = /<@(\d+)>/
        let tokens = Set(content.matches(of: pattern).map { $0.0 })
        guard !tokens.isEmpty else { return parsed }

        // Insert names after parsing so punctuation stays literal, and code
        // examples neither expand tokens nor highlight the reader's row.
        var result = AttributedString()
        for run in parsed.runs {
            let string = String(parsed[run.range].characters)
            var rest = string[...]
            if run.inlinePresentationIntent?.contains(.code) != true {
                for match in string.matches(of: pattern) where tokens.contains(match.0) {
                    result += AttributedString(rest[..<match.range.lowerBound], attributes: run.attributes)
                    let id = Int64(match.1)
                    let name = id.flatMap { names[$0] } ?? "unknown user"
                    var tag = AttributedString("@\(name)", attributes: run.attributes)
                    tag[Mention.self] = id
                    tag.inlinePresentationIntent = (run.inlinePresentationIntent ?? []).union(.stronglyEmphasized)
                    tag.swiftUI.foregroundColor = RipcordTheme.palette.mention
                    tag.swiftUI.backgroundColor = RipcordTheme.palette.mentionTag
                    result += tag
                    rest = string[match.range.upperBound...]
                }
            }
            result += AttributedString(rest, attributes: run.attributes)
        }
        return result
    }

    /// Backslash-escapes Markdown punctuation, so a name renders as written.
    private static func escaped(_ text: String) -> String {
        var out = ""
        for character in text {
            if "\\`*_{}[]()#+-.!<>~|".contains(character) { out.append("\\") }
            out.append(character)
        }
        return out
    }
}
