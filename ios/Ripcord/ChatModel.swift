import Foundation
import Observation
import os

/// One open text channel: its loaded history, kept current by the message
/// events, and the requests that send, edit, and delete messages.
@MainActor
@Observable
final class ChatModel {
    static let pageSize: UInt32 = 50

    let channelId: Int64
    private(set) var list = MessageList()
    private(set) var loadingOlder = false
    /// Whether the last older page failed to load.
    private(set) var olderFailed = false
    /// Why the newest page could not load, while nothing is shown.
    private(set) var loadError: String?
    /// Why the last send, edit, or delete failed.
    var errorMessage: String?
    /// The client's connection generation the last reload asked at. The
    /// server does not replay missed events, so a newer generation needs a
    /// reload.
    @ObservationIgnored private(set) var generation: UInt64

    @ObservationIgnored private let client: Client
    /// Counts reloads, so the answer to a superseded one is dropped.
    @ObservationIgnored private var reloads = 0
    @ObservationIgnored private var markReadTask: Task<Void, Never>?
    /// Rendered message text by id, for the `updatedAt` and the names it was
    /// rendered with.
    @ObservationIgnored private var rendered: [Int64: (updatedAt: Int64?, text: AttributedString)] = [:]
    @ObservationIgnored private var renderedNames: [Int64: String] = [:]
    @ObservationIgnored private var renderedEmojis: [Int64: String] = [:]
    @ObservationIgnored private let log = Logger(subsystem: "nz.ripcord", category: "chat")

    init(channelId: Int64, client: Client) {
        self.channelId = channelId
        self.client = client
        generation = client.generation()
    }

    /// Loads the newest page and marks the channel read: when the chat
    /// opens, after a reconnect, and after the app missed events.
    func reload() async {
        reloads += 1
        let reload = reloads
        generation = client.generation()
        list.reloadStarted()
        do {
            let page = try await client.listMessages(
                channelId: channelId, before: nil, limit: Self.pageSize)
            guard reload == reloads else { return }
            list.mergeNewest(page)
            loadError = nil
        } catch {
            guard reload == reloads else { return }
            list.reloadFailed()
            if list.loaded {
                log.error("reloading messages failed: \(String(describing: error))")
            } else {
                loadError = SessionModel.message(for: error)
            }
            return
        }
        // The user may have left before the history arrived.
        guard !Task.isCancelled else { return }
        await markRead()
    }

    /// Loads the next older page.
    func loadOlder() async {
        guard let cursor = list.olderCursor, !loadingOlder else { return }
        loadingOlder = true
        olderFailed = false
        defer { loadingOlder = false }
        do {
            let page = try await client.listMessages(
                channelId: channelId, before: cursor, limit: Self.pageSize)
            // A reload that started over meanwhile has its own cursor.
            guard list.olderCursor == cursor else { return }
            list.prependOlder(page)
        } catch {
            log.error("loading older messages failed: \(String(describing: error))")
            olderFailed = true
        }
    }

    /// Applies a live event if it is for this channel. Another member's new
    /// message is read soon after, since the channel is on screen.
    func apply(_ event: MessageEvent, myId: Int64?) {
        switch event {
        case .created(let message), .updated(let message):
            guard message.channelId == channelId else { return }
        case .deleted(_, let channelId):
            guard channelId == self.channelId else { return }
        case .lagged:
            return
        }
        list.apply(event)
        if case .created(let message) = event, message.userId != myId {
            // One request for a burst of messages.
            markReadTask?.cancel()
            markReadTask = Task { [weak self] in
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { return }
                await self?.markRead()
            }
        }
    }

    /// Forgets rendered text when the names it used change. Call once per
    /// render, before `text(of:)`.
    func prepareRendering(names: [Int64: String], emojis: [Int64: String]) {
        guard names != renderedNames || emojis != renderedEmojis else { return }
        rendered = [:]
        renderedNames = names
        renderedEmojis = emojis
    }

    /// A message's content as display text, rendered once per edit.
    func text(of message: Message) -> AttributedString {
        if let cached = rendered[message.id], cached.updatedAt == message.updatedAt {
            return cached.text
        }
        let text = MessageText.attributed(
            message.content, names: renderedNames, emojis: renderedEmojis)
        rendered[message.id] = (message.updatedAt, text)
        return text
    }

    /// Sends Markdown `content`; false if it failed.
    func send(_ content: String) async -> Bool {
        do {
            let message = try await client.sendMessage(channelId: channelId, content: content)
            list.apply(.created(message: message))
            return true
        } catch {
            errorMessage = SessionModel.message(for: error)
            return false
        }
    }

    /// Replaces a message's content; false if it failed.
    func edit(_ messageId: Int64, content: String) async -> Bool {
        do {
            let message = try await client.editMessage(messageId: messageId, content: content)
            list.apply(.updated(message: message))
            return true
        } catch {
            errorMessage = SessionModel.message(for: error)
            return false
        }
    }

    func delete(_ messageId: Int64) async {
        do {
            try await client.deleteMessage(messageId: messageId)
            list.apply(.deleted(id: messageId, channelId: channelId))
        } catch {
            errorMessage = SessionModel.message(for: error)
        }
    }

    private func markRead() async {
        do {
            _ = try await client.markRead(channelId: channelId)
        } catch {
            log.error("marking the channel read failed: \(String(describing: error))")
        }
    }
}
