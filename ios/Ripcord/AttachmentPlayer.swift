import AVKit
import SwiftUI
import UniformTypeIdentifiers

extension FileRef {
    var isPlayable: Bool {
        ["video/mp4", "video/x-m4v", "video/quicktime", "audio/mp4", "audio/m4a", "audio/x-m4a", "audio/aac",
         "audio/mpeg", "audio/wav", "audio/x-wav", "audio/flac", "audio/x-flac"].contains(mimeType)
    }
}

/// AVFoundation sees a local identifier, never the server URL or credentials.
/// The delegate runs on the main queue; only Rust performs network I/O.
@MainActor
final class AttachmentLoader: NSObject, @preconcurrency AVAssetResourceLoaderDelegate {
    private let file: FileRef
    private let client: Client
    private var started = false
    private var reads: [ObjectIdentifier: Task<Void, Never>] = [:]
    let player: AVPlayer

    init(client: Client, file: FileRef) {
        self.file = file
        self.client = client
        let url = URL(string: "ripcord-media://attachment/\(file.id)")!
        let asset = AVURLAsset(url: url, options: [
            AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue
        ])
        player = AVPlayer()
        super.init()
        asset.resourceLoader.setDelegate(self, queue: .main)
        let item = AVPlayerItem(asset: asset)
        item.preferredForwardBufferDuration = 5
        player.replaceCurrentItem(with: item)
    }

    func resourceLoader(_ loader: AVAssetResourceLoader,
                        shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest) -> Bool {
        if let info = request.contentInformationRequest {
            info.contentType = UTType(filenameExtension: (file.name as NSString).pathExtension)?.identifier
                ?? UTType(mimeType: file.mimeType)?.identifier
            info.contentLength = file.size
            info.isByteRangeAccessSupported = true
        }
        guard let data = request.dataRequest else {
            request.finishLoading()
            return true
        }
        let id = ObjectIdentifier(request)
        reads[id] = Task { [weak self, file, client] in
            defer { self?.reads[id] = nil }
            let remaining = file.size - data.requestedOffset
            let end = data.requestsAllDataToEndOfResource ? file.size
                : data.requestedOffset + min(Int64(data.requestedLength), remaining)
            do {
                while data.currentOffset < end {
                    try Task.checkCancellation()
                    let count = UInt32(min(256 * 1024, end - data.currentOffset))
                    let bytes = try await client.readAttachmentRange(file: file, offset: data.currentOffset, count: count)
                    guard !Task.isCancelled, !request.isCancelled else { return }
                    if let self, !self.started {
                        self.started = true
                        client.attachmentStreamStarted()
                    }
                    data.respond(with: bytes)
                }
                request.finishLoading()
            } catch {
                if !request.isCancelled { request.finishLoading(with: URLError(.cannotLoadFromNetwork)) }
            }
        }
        return true
    }

    func resourceLoader(_ loader: AVAssetResourceLoader, didCancel request: AVAssetResourceLoadingRequest) {
        reads.removeValue(forKey: ObjectIdentifier(request))?.cancel()
    }

    func stop() {
        player.replaceCurrentItem(with: nil)
        for task in reads.values { task.cancel() }
    }
}

struct AttachmentPlayer: View {
    let client: Client
    let file: FileRef
    @State private var loader: AttachmentLoader?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            VideoPlayer(player: loader?.player)
                .navigationTitle(file.originalName)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }.accessibilityIdentifier("closePlayer")
                    }
                }
        }
        .onAppear {
            loader = AttachmentLoader(client: client, file: file)
            loader?.player.play()
        }
        .onDisappear { loader?.stop() }
    }
}
