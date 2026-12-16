import Foundation
import Observation
import PhotosUI
import SwiftUI
import UIKit
import os

/// A photo uploaded for the next message, with its preview.
struct PendingFile: Identifiable {
    /// The server deletes a temporary file unused for 5 minutes; this leaves
    /// time for the send to reach it.
    static let lifetime: TimeInterval = 270

    let file: TempFile
    let preview: UIImage?
    let uploadedAt: Date
    var id: String { file.id }

    func expired(now: Date) -> Bool {
        now.timeIntervalSince(uploadedAt) >= Self.lifetime
    }
}

/// Kept by the session per destination, unlike the history and image cache.
/// In-flight operations always finish against this object, even after a pop.
@MainActor
@Observable
final class ChatDraft {
    // An edit and the unsent message behind it are separate operations, even
    // with identical text. A late failure belongs only to the submitted revision.
    private(set) var revision = 0
    var retryRevision: Int?
    var showRetry: Bool { retryRevision == revision }

    var text = "" {
        didSet { if editing == nil && text != oldValue { revision += 1 } }
    }
    var editing: Message? {
        didSet { if editing != oldValue { revision += 1 } }
    }
    var pending: [PendingFile] = [] {
        didSet { if editing == nil { revision += 1 } }
    }
    var uploading = 0
    var sending = false
    var errorMessage: String?

    var input: String {
        get { editing?.content ?? text }
        set {
            if editing != nil { editing?.content = newValue } else { text = newValue }
        }
    }
}

enum MessageFailure: Equatable {
    case unavailable
    case retryable(String)

    init(_ error: any Error, in destination: ChatDestination) {
        // A DM refusal can involve another member's private settings.
        if destination.isDirect, let api = error as? RipcordError, case .Api(.forbidden, _, _, _) = api {
            self = .unavailable
        } else {
            self = .retryable(SessionModel.message(for: error))
        }
    }

    var message: String {
        switch self {
        case .unavailable: "This conversation is unavailable."
        case .retryable(let message): message
        }
    }
}

/// The open chat's history, typing indicators and requests.
@MainActor
@Observable
final class ChatModel {
    static let pageSize: UInt32 = 50

    let destination: ChatDestination
    let channelId: Int64?
    let draft: ChatDraft
    private(set) var list = MessageList()
    private(set) var loadingOlder = false
    private(set) var olderError: MessageFailure?
    private(set) var loadError: MessageFailure?
    private(set) var typing = TypingIndicator()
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
    /// Previews use the full proxy URL. Attachments keep their file id as
    /// the key so signing a new link doesn't invalidate the thumbnail.
    @ObservationIgnored private let thumbnails: NSCache<NSString, UIImage> = {
        let cache = NSCache<NSString, UIImage>()
        cache.totalCostLimit = 64 << 20
        return cache
    }()

    init(destination: ChatDestination, channelId: Int64?, draft: ChatDraft, client: Client) {
        self.destination = destination
        self.channelId = channelId
        self.draft = draft
        self.client = client
        generation = client.generation()
    }

    /// Loads the newest page and marks the channel read: when the chat
    /// opens, after a reconnect, and after the app missed events. With
    /// `startingOver`, older loaded pages go too, as when their links stop
    /// working.
    func reload(startingOver: Bool = false) async {
        reloads += 1
        let reload = reloads
        generation = client.generation()
        guard let channelId else {
            list.mergeNewest(MessagePage(messages: [], nextCursor: nil))
            return
        }
        // A cascade can remove posts from any page, including while offline.
        if destination.isGroup && startingOver { list = MessageList() }
        list.reloadStarted(startingOver: startingOver || destination.isGroup)
        do {
            let page = try await client.listMessages(
                channelId: channelId, before: nil, limit: Self.pageSize)
            guard reload == reloads else { return }
            list.mergeNewest(page)
            loadError = nil
            olderError = nil
        } catch {
            guard reload == reloads else { return }
            list.reloadFailed()
            let failure = MessageFailure(error, in: destination)
            if list.loaded && failure != .unavailable {
                log.error("reloading messages failed: \(String(describing: error))")
            } else {
                loadError = failure
            }
            return
        }
        // The user may have left before the history arrived.
        guard !Task.isCancelled, !destination.isDirect else { return }
        await markRead()
    }

    /// Loads the next older page.
    func loadOlder() async {
        guard let channelId, let cursor = list.olderCursor, !loadingOlder else { return }
        let reload = reloads
        loadingOlder = true
        olderError = nil
        defer { loadingOlder = false }
        do {
            let page = try await client.listMessages(
                channelId: channelId, before: cursor, limit: Self.pageSize)
            // A reload that started over meanwhile has its own cursor.
            guard reload == reloads, list.olderCursor == cursor else { return }
            list.prependOlder(page)
        } catch {
            guard reload == reloads, list.olderCursor == cursor else { return }
            olderError = MessageFailure(error, in: destination)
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
        case .historyInvalidated(let channelId):
            if channelId == self.channelId { Task { await reload(startingOver: true) } }
            return
        case .lagged:
            return
        }
        list.apply(event)
        if case .created(let message) = event { typing.stopped(message.userId) }
        if !destination.isDirect, case .created(let message) = event, message.userId != myId {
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
        guard let channelId else { return }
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

    private func thumbnailKey(file: FileRef?, url: URL) -> NSString {
        (file.map { String($0.id) } ?? url.absoluteString) as NSString
    }

    /// Downloads and decodes off the main actor. Only successful loads are cached.
    func thumbnail(of file: FileRef? = nil, url: URL) async -> UIImage? {
        let key = thumbnailKey(file: file, url: url)
        if let cached = thumbnails.object(forKey: key) { return cached }
        let loaded = await Task.detached(priority: .utility) {
            await Images.thumbnail(from: url)
        }.value
        guard let image = loaded else { return nil }
        let cost = image.cgImage.map { $0.bytesPerRow * $0.height } ?? 0
        thumbnails.setObject(image, forKey: key, cost: cost)
        return image
    }

    func cachedThumbnail(of file: FileRef? = nil, url: URL) -> UIImage? {
        thumbnails.object(forKey: thumbnailKey(file: file, url: url))
    }

    /// Count photo preparation as well as the upload, so a send cannot
    /// overtake the selected photo while it is being decoded.
    func attach(_ item: PhotosPickerItem) async {
        guard !destination.isDirect else { return }
        draft.uploading += 1
        defer { draft.uploading -= 1 }
        let photo = await Task.detached(priority: .userInitiated) {
            () -> (jpeg: Data, preview: UIImage)? in
            guard let data = try? await item.loadTransferable(type: Data.self) else { return nil }
            return Images.preparePhoto(data)
        }.value
        guard let photo else {
            draft.errorMessage = "Couldn't read the photo."
            return
        }
        #if DEBUG
            // Makes the upload refresh the tokens, as after the access token
            // expires.
            if ProcessInfo.processInfo.environment["RIPCORD_REFUSE_UPLOAD_TOKEN"] == "1" {
                client.expireAccessTokenForTesting()
            }
        #endif
        do {
            let file = try await client.upload(fileName: "photo.jpg", bytes: photo.jpeg)
            draft.pending.append(PendingFile(file: file, preview: photo.preview, uploadedAt: .now))
        } catch {
            draft.errorMessage = SessionModel.message(for: error)
        }
    }

    /// Drops a pending upload and deletes it from the server.
    func removePending(_ id: String) {
        draft.pending.removeAll { $0.id == id }
        Task { [client, log] in
            do {
                try await client.deleteTempFile(fileId: id)
            } catch {
                log.error("deleting a temporary file failed: \(String(describing: error))")
            }
        }
    }

    /// Capture the submitted text, edit target and files before suspending.
    /// Never clear new input, or retry an ambiguous failure automatically.
    /// True means a new message was sent, so follow the latest message.
    func submit() async -> Bool {
        guard !draft.sending, draft.editing != nil || draft.uploading == 0 else { return false }
        let sent = draft.input
        let content = sent.trimmingCharacters(in: .whitespacesAndNewlines)
        let files = draft.editing == nil && !destination.isDirect ? draft.pending.map(\.id) : []
        guard !content.isEmpty || !files.isEmpty else { return false }
        let revision = draft.revision
        draft.retryRevision = nil
        let now = Date.now
        if !files.isEmpty, draft.pending.contains(where: { $0.expired(now: now) }) {
            draft.pending.removeAll { $0.expired(now: now) }
            draft.errorMessage = Self.expiredPhoto
            return false
        }
        draft.sending = true
        defer { draft.sending = false }
        do {
            if let edit = draft.editing {
                let message = try await client.editMessage(messageId: edit.id, content: content)
                list.apply(.updated(message: message))
                if draft.editing == edit { draft.editing = nil }
                return false
            }
            let message: Message
            if let channelId {
                message = try await client.sendMessage(channelId: channelId, content: content, files: files)
            } else if case .peer(let peer) = destination {
                message = try await client.sendDirect(peerId: peer, content: content)
            } else {
                return false
            }
            draft.pending.removeAll { files.contains($0.id) }
            if draft.text == sent { draft.text = "" }
            list.apply(.created(message: message))
            return true
        } catch RipcordError.Api(.notFound, _, _, _) where !files.isEmpty {
            // The server let an upload go before its time was up.
            draft.pending.removeAll { files.contains($0.id) }
            draft.errorMessage = Self.expiredPhoto
            return false
        } catch {
            let failure = MessageFailure(error, in: destination)
            if failure != .unavailable { draft.retryRevision = revision }
            draft.errorMessage = failure.message
            return false
        }
    }

    static let expiredPhoto = "The photo waited too long to be sent. Attach the photo again."

    func changeReaction(_ messageId: Int64, emoji: String, removeOnly: Bool = false) async {
        do {
            let message = if removeOnly {
                try await client.removeReaction(messageId: messageId, emoji: emoji)
            } else {
                try await client.toggleReaction(messageId: messageId, emoji: emoji)
            }
            list.apply(.updated(message: message))
        } catch {
            draft.errorMessage = MessageFailure(error, in: destination).message
        }
    }

    func removePreview(_ messageId: Int64) async {
        do {
            try await client.removePreview(messageId: messageId)
        } catch {
            draft.errorMessage = SessionModel.message(for: error)
        }
    }

    func delete(_ messageId: Int64) async {
        guard let channelId else { return }
        do {
            try await client.deleteMessage(messageId: messageId)
            list.apply(.deleted(id: messageId, channelId: channelId))
        } catch {
            draft.errorMessage = MessageFailure(error, in: destination).message
        }
    }

    func markRead(through messageId: Int64? = nil) async {
        guard let channelId else { return }
        do {
            if destination.isDirect {
                guard let messageId else { return }
                _ = try await client.markDirectRead(channelId: channelId, messageId: messageId)
            } else {
                _ = try await client.markRead(channelId: channelId)
            }
        } catch {
            log.error("marking the channel read failed: \(String(describing: error))")
        }
    }
}
