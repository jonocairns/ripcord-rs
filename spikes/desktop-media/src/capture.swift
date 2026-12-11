// Screen share capture for the media spike, called from Rust over a C ABI.
//
// The audio half is the ScreenCaptureKit code from
// apps/desktop/sidecar/src/macos_app_audio_capture.swift, moved in-process: the
// same display filter, 48 kHz mono float target format, and AVAudioConverter
// path. Instead of writing packets to stdout it hands samples to Rust, which
// publishes them as a screen-share-audio track. The same SCStream also
// delivers the display frames as full-range NV12 CVPixelBuffers, which go
// straight into libwebrtc's VideoToolbox encoder.
//
// `synthetic` replaces ScreenCaptureKit with a timer that draws a moving box
// into pooled NV12 buffers, for runs where Screen Recording is unavailable.
// `noisePct` fills that share of each synthetic frame's rows with noise, to load
// the encoder. `windowPID` > 0 shares that process's largest window instead of
// the display.

import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

public typealias RcVideoCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafeMutableRawPointer) -> Void
public typealias RcAudioCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<Float>, Int) -> Void

private let pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange

private final class Capture: NSObject, SCStreamOutput, SCStreamDelegate {
    let ctx: UnsafeMutableRawPointer?
    let onVideo: RcVideoCallback
    let onAudio: RcAudioCallback
    let videoQueue = DispatchQueue(label: "rc.capture.video")
    let audioQueue = DispatchQueue(label: "rc.capture.audio")
    let targetFormat = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 1)!
    var stream: SCStream?
    var timer: DispatchSourceTimer?
    var pool: CVPixelBufferPool?
    var tick = 0
    var frames = 0
    var countStart = 0.0
    var frameInterval = 0.0
    var nextFrameDue = 0.0
    var noisePct = 0
    var rng: UInt64 = 0x9E37_79B9_7F4A_7C15

    init(ctx: UnsafeMutableRawPointer?, onVideo: RcVideoCallback, onAudio: RcAudioCallback) {
        self.ctx = ctx
        self.onVideo = onVideo
        self.onAudio = onAudio
    }

    func startScreen(width: Int, height: Int, fps: Int, windowPID: Int32) async throws {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        let filter: SCContentFilter
        if windowPID > 0 {
            let windows = content.windows.filter { $0.owningApplication?.processID == windowPID }
            guard let window = windows.max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }) else {
                throw NSError(domain: "rccapture", code: 1, userInfo: [NSLocalizedDescriptionKey: "no window for pid \(windowPID)"])
            }
            // Only this window: nothing else on the desktop reaches the share. Audio
            // is then that window's app's audio, not the system mix.
            filter = SCContentFilter(desktopIndependentWindow: window)
        } else {
            // c3 needs a display picker: the first display is not necessarily the main one.
            guard let display = content.displays.first else {
                throw NSError(domain: "rccapture", code: 1, userInfo: [NSLocalizedDescriptionKey: "no shareable display"])
            }
            filter = SCContentFilter(display: display, excludingWindows: [])
        }
        let configuration = SCStreamConfiguration()
        configuration.width = width
        configuration.height = height
        configuration.scalesToFit = true
        // ScreenCaptureKit hands frames over on display refreshes, so a minimum
        // interval of exactly 1/fps loses refreshes that land just short of it (30p
        // arrived at 28.7 fps on a 95 Hz display). Take changed frames up to 120 Hz
        // and pace to the target in `stream(_:didOutputSampleBuffer:of:)`.
        configuration.minimumFrameInterval = CMTime(value: 1, timescale: 120)
        frameInterval = 1.0 / Double(fps)
        configuration.pixelFormat = pixelFormat
        configuration.queueDepth = 6
        configuration.showsCursor = true
        configuration.capturesAudio = true
        configuration.excludesCurrentProcessAudio = true
        configuration.sampleRate = 48_000
        configuration.channelCount = 1

        let stream = SCStream(filter: filter, configuration: configuration, delegate: self)
        try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)
        try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
        try await stream.startCapture()
        self.stream = stream
    }

    func startSynthetic(width: Int, height: Int, fps: Int) {
        let attributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: pixelFormat,
            kCVPixelBufferWidthKey: width,
            kCVPixelBufferHeightKey: height,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
        ]
        CVPixelBufferPoolCreate(nil, nil, attributes as CFDictionary, &pool)
        let timer = DispatchSource.makeTimerSource(flags: .strict, queue: videoQueue)
        timer.schedule(deadline: .now(), repeating: .nanoseconds(1_000_000_000 / fps), leeway: .microseconds(500))
        timer.setEventHandler { [weak self] in self?.drawSyntheticFrame(width: width, height: height) }
        timer.resume()
        self.timer = timer
    }

    private func drawSyntheticFrame(width: Int, height: Int) {
        guard let pool else { return }
        var buffer: CVPixelBuffer?
        guard CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer) == kCVReturnSuccess, let buffer else { return }
        tick += 1
        CVPixelBufferLockBaseAddress(buffer, [])
        let luma = CVPixelBufferGetBaseAddressOfPlane(buffer, 0)!.assumingMemoryBound(to: UInt8.self)
        let lumaStride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0)
        let chroma = CVPixelBufferGetBaseAddressOfPlane(buffer, 1)!
        let chromaStride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 1)
        // A static vertical gradient like a document, a box moving across it,
        // and a strip of changing stripes like a ticking clock.
        let box = 240
        let boxX = (tick * 12) % max(1, width - box)
        let boxY = (tick * 7) % max(1, height - box)
        for row in 0..<height {
            let line = luma + row * lumaStride
            memset(line, Int32(40 + row * 160 / height), width)
            if row >= boxY && row < boxY + box { memset(line + boxX, 235, box) }
            if row < 48 { memset(line + (tick * 31) % (width - 200), 16, 200) }
        }
        for row in 0..<(height * noisePct / 100) {
            let words = UnsafeMutableRawPointer(luma + row * lumaStride).assumingMemoryBound(to: UInt64.self)
            for i in 0..<(width / 8) {
                rng ^= rng << 13
                rng ^= rng >> 7
                rng ^= rng << 17
                words[i] = rng
            }
        }
        memset(chroma, 128, chromaStride * height / 2)
        CVPixelBufferUnlockBaseAddress(buffer, [])
        onVideo(ctx, Unmanaged.passRetained(buffer).toOpaque())
    }

    func stop() async {
        if let stream {
            try? await stream.stopCapture()
            try? stream.removeStreamOutput(self, type: .screen)
            try? stream.removeStreamOutput(self, type: .audio)
            self.stream = nil
        }
        timer?.cancel()
        // Drain both queues so no callback runs after Rust frees `ctx`.
        videoQueue.sync {}
        audioQueue.sync {}
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        fputs("[rccapture] stream stopped: \(error.localizedDescription)\n", stderr)
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of outputType: SCStreamOutputType) {
        switch outputType {
        case .screen:
            // Idle frames (no screen change) carry no image; skip them.
            guard let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false)
                as? [[SCStreamFrameInfo: Any]],
                let rawStatus = attachments.first?[.status] as? Int,
                SCFrameStatus(rawValue: rawStatus) == .complete,
                let image = CMSampleBufferGetImageBuffer(sampleBuffer)
            else { return }
            // Log the delivered frame rate, which bounds what the receiver can see.
            let now = CMSampleBufferGetPresentationTimeStamp(sampleBuffer).seconds
            frames += 1
            if now - countStart >= 2 {
                print(String(format: "SCK fps=%.1f", Double(frames) / (now - countStart)))
                fflush(stdout)
                (frames, countStart) = (0, now)
            }
            // Forward a frame once it is due, with half an interval of slack: the
            // due time keeps the average at or under the target, and the slack keeps
            // refresh-aligned frames from slipping to the next refresh.
            guard now >= nextFrameDue - frameInterval / 2 else { return }
            nextFrameDue = max(nextFrameDue, now - frameInterval) + frameInterval
            onVideo(ctx, Unmanaged.passRetained(image).toOpaque())
        case .audio:
            do {
                let converted = try convert(sampleBuffer: sampleBuffer)
                guard let samples = converted.floatChannelData?.pointee else { return }
                onAudio(ctx, samples, Int(converted.frameLength))
            } catch {
                fputs("[rccapture] \(error)\n", stderr)
            }
        default:
            return
        }
    }

    // From the sidecar's AudioCaptureOutput.convert.
    private func convert(sampleBuffer: CMSampleBuffer) throws -> AVAudioPCMBuffer {
        guard let formatDescription = CMSampleBufferGetFormatDescription(sampleBuffer),
              let streamDescription = CMAudioFormatDescriptionGetStreamBasicDescription(formatDescription),
              let sourceFormat = AVAudioFormat(streamDescription: streamDescription)
        else { throw NSError(domain: "rccapture", code: 2, userInfo: [NSLocalizedDescriptionKey: "missing audio format"]) }

        let frameCount = CMSampleBufferGetNumSamples(sampleBuffer)
        let bufferListSize = MemoryLayout<AudioBufferList>.size +
            max(0, Int(sourceFormat.channelCount) - 1) * MemoryLayout<AudioBuffer>.size
        let rawBufferList = UnsafeMutableRawPointer.allocate(
            byteCount: bufferListSize, alignment: MemoryLayout<AudioBufferList>.alignment)
        defer { rawBufferList.deallocate() }
        let audioBufferList = rawBufferList.bindMemory(to: AudioBufferList.self, capacity: 1)
        var blockBuffer: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer, bufferListSizeNeededOut: nil, bufferListOut: audioBufferList,
            bufferListSize: bufferListSize, blockBufferAllocator: nil, blockBufferMemoryAllocator: nil,
            flags: UInt32(kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment),
            blockBufferOut: &blockBuffer)
        guard status == noErr,
              let sourceBuffer = AVAudioPCMBuffer(pcmFormat: sourceFormat, frameCapacity: AVAudioFrameCount(frameCount))
        else { throw NSError(domain: "rccapture", code: 3, userInfo: [NSLocalizedDescriptionKey: "audio buffer list \(status)"]) }
        sourceBuffer.frameLength = AVAudioFrameCount(frameCount)

        let captured = UnsafeMutableAudioBufferListPointer(audioBufferList)
        let destination = UnsafeMutableAudioBufferListPointer(sourceBuffer.mutableAudioBufferList)
        for index in 0..<min(captured.count, destination.count) {
            guard let src = captured[index].mData, let dst = destination[index].mData else { continue }
            memcpy(dst, src, Int(captured[index].mDataByteSize))
            destination[index].mDataByteSize = captured[index].mDataByteSize
        }

        if sourceFormat.sampleRate == targetFormat.sampleRate,
           sourceFormat.channelCount == targetFormat.channelCount,
           sourceFormat.commonFormat == targetFormat.commonFormat,
           sourceFormat.isInterleaved == targetFormat.isInterleaved {
            return sourceBuffer
        }

        guard let converter = AVAudioConverter(from: sourceFormat, to: targetFormat),
              let convertedBuffer = AVAudioPCMBuffer(
                pcmFormat: targetFormat,
                frameCapacity: AVAudioFrameCount(ceil(Double(frameCount) * targetFormat.sampleRate / sourceFormat.sampleRate)) + 64)
        else { throw NSError(domain: "rccapture", code: 4, userInfo: [NSLocalizedDescriptionKey: "converter"]) }
        var provided = false
        var conversionError: NSError?
        _ = converter.convert(to: convertedBuffer, error: &conversionError) { _, outStatus in
            if provided {
                outStatus.pointee = .endOfStream
                return nil
            }
            provided = true
            outStatus.pointee = .haveData
            return sourceBuffer
        }
        if let conversionError { throw conversionError }
        return convertedBuffer
    }
}

/// Starts capture and returns a handle, or nil after printing the reason to stderr.
/// Blocks until ScreenCaptureKit has started, so call it off the main thread.
@_cdecl("rc_capture_start")
public func rcCaptureStart(
    _ width: Int32, _ height: Int32, _ fps: Int32, _ synthetic: Bool, _ noisePct: Int32, _ windowPID: Int32,
    _ ctx: UnsafeMutableRawPointer?, _ onVideo: RcVideoCallback, _ onAudio: RcAudioCallback
) -> UnsafeMutableRawPointer? {
    let capture = Capture(ctx: ctx, onVideo: onVideo, onAudio: onAudio)
    capture.noisePct = Int(noisePct)
    if synthetic {
        capture.startSynthetic(width: Int(width), height: Int(height), fps: Int(fps))
        return Unmanaged.passRetained(capture).toOpaque()
    }
    let done = DispatchSemaphore(value: 0)
    var failure: Error?
    Task {
        do { try await capture.startScreen(width: Int(width), height: Int(height), fps: Int(fps), windowPID: windowPID) } catch { failure = error }
        done.signal()
    }
    done.wait()
    if let failure {
        let code = (failure as NSError).code
        fputs("[rccapture] start failed (\(code)): \(failure.localizedDescription)\n", stderr)
        return nil
    }
    return Unmanaged.passRetained(capture).toOpaque()
}

/// Stops capture. No callback runs after this returns.
@_cdecl("rc_capture_stop")
public func rcCaptureStop(_ handle: UnsafeMutableRawPointer) {
    let capture = Unmanaged<Capture>.fromOpaque(handle).takeRetainedValue()
    let done = DispatchSemaphore(value: 0)
    Task {
        await capture.stop()
        done.signal()
    }
    done.wait()
}
