import Foundation
import ImageIO
import UIKit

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
    static func thumbnail(from url: URL) async -> UIImage? {
        do {
            let (file, response) = try await URLSession.shared.download(from: url)
            defer { try? FileManager.default.removeItem(at: file) }
            guard (response as? HTTPURLResponse)?.statusCode == 200,
                let source = CGImageSourceCreateWithURL(file as CFURL, nil),
                let image = downscaled(source, maxPixelSize: thumbnailPixels)
            else { return nil }
            return UIImage(cgImage: image)
        } catch {
            return nil
        }
    }
}
