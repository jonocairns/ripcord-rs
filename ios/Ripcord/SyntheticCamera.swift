#if DEBUG && targetEnvironment(simulator)
    import AVFoundation
    import LiveKit

    /// Two distinct moving test patterns. No host camera or stored media.
    func syntheticCamera(_ source: LocalVideoTrack, lens: AVCaptureDevice.Position) -> Task<Void, Never> {
        Task.detached {
            guard let capturer = source.capturer as? BufferCapturer else { return }
            let front = lens == .front
            let width = front ? 480 : 640
            let height = 360
            var x = 0
            while !Task.isCancelled {
                var pixelBuffer: CVPixelBuffer?
                CVPixelBufferCreate(nil, width, height, kCVPixelFormatType_32BGRA, nil, &pixelBuffer)
                guard let pixels = pixelBuffer else { return }
                CVPixelBufferLockBaseAddress(pixels, [])
                let context = CGContext(data: CVPixelBufferGetBaseAddress(pixels), width: width, height: height,
                    bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(pixels),
                    space: CGColorSpaceCreateDeviceRGB(),
                    bitmapInfo: CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue)
                context?.setFillColor(red: front ? 0.12 : 0.55, green: 0.28, blue: front ? 0.55 : 0.2, alpha: 1)
                context?.fill(CGRect(x: 0, y: 0, width: width, height: height))
                context?.setFillColor(gray: 1, alpha: 1)
                context?.fillEllipse(in: CGRect(x: x, y: 140, width: 80, height: 80))
                CVPixelBufferUnlockBaseAddress(pixels, [])
                capturer.capture(pixels)
                x = (x + 6) % (width - 80)
                try? await Task.sleep(for: .milliseconds(66))
            }
        }
    }
#endif
