import Foundation
import Observation
import UIKit
import os

/// A photo uploaded for the next message, with its preview.
struct PendingFile: Identifiable {
    let file: TempFile
    let preview: UIImage?
    var id: String { file.id }
}

/// One open text channel: its loaded history, kept current by the message
/// events, who is typing in it, the composer's pending uploads, and the
/// requests that send, edit, delete, and react to messages.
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
    /// Why the last request failed.
    var errorMessage: String?
    private(set) var typing = TypingIndicator()
    /// Uploads for the next message, in the order they finished.
    private(set) var pending: [PendingFile] = []
    /// Uploads still in flight.
    private(set) var uploading = 0
    /// The client's connection generation the last reload asked at. The
    /// server does not replay missed events, so a newer generation needs a
    /// reload.
    @ObservationIgnored private(set) var generation: UInt64

    @ObservationIgnored private let client: Client
    /// Counts reloads, so the answer to a superseded one is dropped.
    @ObservationIgnored private var reloads = 0
    @ObservationIgnored private var markReadTask: Task<Void, Never>?
    /// When `messages.typing` last went out.
    @ObservationIgnored private var typingSignalled: Date?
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
        case .typing(let channelId, let userId):
            guard channelId == self.channelId, userId != myId else { return }
            typing.signalled(userId, at: .now)
            // Hides the line once nobody signalled again.
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(TypingIndicator.shown))
                self?.typing.expire(now: .now)
            }
            return
        case .fileAccessChanged(let channelId):
            // Attachment links signed before stopped working, as on desktop.
            if channelId == self.channelId { Task { await reload() } }
            return
        case .lagged:
            return
        }
        list.apply(event)
        if case .created(let message) = event { typing.stopped(message.userId) }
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

    /// Tells the channel the user is typing, at most every 3 seconds, as
    /// desktop does.
    func typed() {
        if let typingSignalled, Date.now.timeIntervalSince(typingSignalled) < 3 { return }
        typingSignalled = .now
        Task { [client, channelId, log] in
            do {
                try await client.signalTyping(channelId: channelId)
            } catch {
                log.debug("signalling typing failed: \(String(describing: error))")
            }
        }
    }

    /// Uploads a file for the next message.
    func attach(name: String, data: Data) async {
        uploading += 1
        defer { uploading -= 1 }
        do {
            let file = try await client.upload(fileName: name, bytes: data)
            let preview = UIImage(data: data)?.preparingThumbnail(of: CGSize(width: 128, height: 128))
            pending.append(PendingFile(file: file, preview: preview))
        } catch {
            errorMessage = SessionModel.message(for: error)
        }
    }

    /// Drops a pending upload and deletes it from the server.
    func removePending(_ id: String) {
        pending.removeAll { $0.id == id }
        Task { [client, log] in
            do {
                try await client.deleteTempFile(fileId: id)
            } catch {
                log.error("deleting a temporary file failed: \(String(describing: error))")
            }
        }
    }

    /// Sends Markdown `content` with the pending uploads; false if it
    /// failed.
    func send(_ content: String) async -> Bool {
        let files = pending.map(\.id)
        do {
            let message = try await client.sendMessage(
                channelId: channelId, content: content, files: files)
            pending.removeAll { files.contains($0.id) }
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

    /// Adds or removes the user's reaction.
    func toggleReaction(_ messageId: Int64, emoji: String) async {
        do {
            let message = try await client.toggleReaction(messageId: messageId, emoji: emoji)
            list.apply(.updated(message: message))
        } catch {
            errorMessage = SessionModel.message(for: error)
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
