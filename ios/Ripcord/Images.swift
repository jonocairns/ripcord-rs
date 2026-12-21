import Foundation
import ImageIO
import SwiftUI
import UIKit

/// Public assets and preview images must not redirect to other hosts.
private final class NoRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest) async -> URLRequest? { nil }
}

enum ServerFiles {
    // Only public resources use URLSession. Attachments go through the signed-in client.
    private static let session = URLSession(configuration: .ephemeral, delegate: NoRedirects(), delegateQueue: nil)

    private static func validate(_ url: URL) throws {
        guard var origin = URLComponents(url: url, resolvingAgainstBaseURL: false) else { throw URLError(.badURL) }
        origin.path = ""
        origin.query = nil
        guard let address = origin.string, serverOrigin(address: address) == address else { throw URLError(.badURL) }
    }

    static func image(_ url: URL, attachment: (Client, FileRef)?) async throws -> UIImage {
        if let attachment {
            let local = try await download(url, attachment: attachment)
            defer { try? FileManager.default.removeItem(at: local) }
            guard let image = UIImage(data: try Data(contentsOf: local)) else { throw URLError(.cannotDecodeContentData) }
            return image
        }
        try validate(url)
        let (data, response) = try await session.data(from: url)
        guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw URLError(.badServerResponse) }
        guard let image = UIImage(data: data) else { throw URLError(.cannotDecodeContentData) }
        return image
    }

    static func download(_ url: URL, attachment: (Client, FileRef)?) async throws -> URL {
        if let (client, file) = attachment {
            let local = FileManager.default.temporaryDirectory.appending(component: UUID().uuidString)
            do {
                try await client.downloadAttachment(file: file, destination: local.path)
                return local
            } catch {
                try? FileManager.default.removeItem(at: local)
                throw error
            }
        }
        try validate(url)
        let (file, response) = try await session.download(from: url)
        guard (response as? HTTPURLResponse)?.statusCode == 200 else {
            try? FileManager.default.removeItem(at: file)
            throw URLError(.badServerResponse)
        }
        return file
    }
}

struct ServerImage<Content: View>: View {
    let url: URL?
    var attachment: (Client, FileRef)? = nil
    @ViewBuilder let content: (AsyncImagePhase) -> Content
    @State private var loadedURL: URL?
    @State private var phase = AsyncImagePhase.empty

    var body: some View {
        content(loadedURL == url ? phase : .empty).task(id: url) {
            guard let url else { return }
            if loadedURL == url, case .success = phase { return }
            do {
                let image = try await ServerFiles.image(url, attachment: attachment)
                guard !Task.isCancelled else { return }
                phase = .success(Image(uiImage: image))
            } catch {
                guard !Task.isCancelled else { return }
                phase = .failure(error)
            }
            loadedURL = url
        }
    }
}

/// Decodes images through ImageIO at a bounded size, so a phone photo never
/// sits in memory at full resolution. Call these off the main actor.
enum Images {
    /// The longer side of a history thumbnail: 260 pt at 3x.
    static let thumbnailPixels = 780
    /// The longer side of an uploaded photo.
    static let uploadPixels = 2048

    /// The first image in `source`, upright and scaled to fit
    /// `maxPixelSize`, decoded now rather than on first draw.
    static func downscaled(_ source: CGImageSource, maxPixelSize: Int) -> CGImage? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    /// A picked photo ready to upload: a JPEG at most `uploadPixels` on its
    /// longer side, without the original's location or other metadata, and
    /// a preview for the composer. Nil when `data` is not an image.
    static func preparePhoto(_ data: Data) -> (jpeg: Data, preview: UIImage)? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
            let photo = downscaled(source, maxPixelSize: uploadPixels),
            let jpeg = UIImage(cgImage: photo).jpegData(compressionQuality: 0.85),
            let preview = downscaled(source, maxPixelSize: 192)
        else { return nil }
        return (jpeg, UIImage(cgImage: preview))
    }

    /// Downloads the image at `url` to a file and decodes it as a
    /// thumbnail, so neither the download nor the full image is held in
    /// memory. Nil when it cannot be loaded.
    static func thumbnail(from url: URL, attachment: (Client, FileRef)?) async -> UIImage? {
        do {
            let file = try await ServerFiles.download(url, attachment: attachment)
            defer { try? FileManager.default.removeItem(at: file) }
            guard let source = CGImageSourceCreateWithURL(file as CFURL, nil),
                let image = downscaled(source, maxPixelSize: thumbnailPixels)
            else { return nil }
            return UIImage(cgImage: image)
        } catch {
            return nil
        }
    }
}
