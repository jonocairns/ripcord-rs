// Screen, window and camera capture for the desktop app, called from Rust
// over a C ABI (see capture.rs). Built into a dylib by build.rs.
//
// Screen share comes from the media spike (spikes/desktop-media), whose
// audio half is the ScreenCaptureKit code from
// apps/desktop/sidecar/src/macos_app_audio_capture.swift: the same 48 kHz mono
// float target and AVAudioConverter path. Full-range NV12 frames go straight
// into libwebrtc's VideoToolbox encoder. Audio uses its own content filter.
//
// Every callback into Rust runs inside an autorelease pool. libwebrtc's
// Objective-C bridge autoreleases per frame, and without a pool the frames
// leak as IOSurfaces.

import AppKit
import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

public typealias RcVideoCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafeMutableRawPointer) -> Void
public typealias RcVideoPaused = @convention(c) (UnsafeMutableRawPointer?) -> Bool
public typealias RcAudioCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<Float>, Int) -> Void
public typealias RcEndedCallback = @convention(c) (UnsafeMutableRawPointer?) -> Void
public typealias RcSourceCallback = @convention(c) (UnsafeMutableRawPointer?, Int32, UInt32, UnsafePointer<CChar>, UInt32) -> Void
public typealias RcCameraCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<CChar>, UnsafePointer<CChar>) -> Void

private let pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
private let kindDisplay: Int32 = 0
private let kindWindow: Int32 = 1
private let kindSynthetic: Int32 = 2
private let kindAudioApp: Int32 = 3

// A CGWindowID identifies a window in this login session. Pin its owner's
// launch too: neither a PID nor a bundle identifier identifies a launch.
private enum Picture {
    case window(CGWindowID, NSRunningApplication)
    case display(CGDirectDisplayID, CFUUID)
}

// Refreshing the picker invalidates all tokens. Never recycle one, even
// across kinds: zero means there is no eligible audio owner.
private let pickerLock = NSLock()
private var lastToken: UInt32 = 0
private var pictures: [UInt32: Picture] = [:]
private var audioApps: [UInt32: NSRunningApplication] = [:]

private func nextToken() -> UInt32? {
    guard lastToken < UInt32.max else { return nil }
    lastToken += 1
    return lastToken
}

private func displayUUID(_ id: CGDirectDisplayID) -> CFUUID? {
    CGDisplayCreateUUIDFromDisplayID(id)?.takeRetainedValue()
}

// A minimized, hidden or off-Space app can still play sound. Keep these
// results separate from the on-screen windows eligible for the picture.
private func audioApplications() async throws -> [SCRunningApplication] {
    let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: false)
    return content.applications
}

private func fail(_ message: String) -> NSError {
    NSError(domain: "ripcordmedia", code: 1, userInfo: [NSLocalizedDescriptionKey: message])
}

/// Runs `body` on a fresh task and waits for it. Call off the main thread.
private func blocking<T>(_ body: @escaping () async throws -> T) -> Result<T, Error> {
    let done = DispatchSemaphore(value: 0)
    var result: Result<T, Error> = .failure(fail("not run"))
    Task {
        do { result = .success(try await body()) } catch { result = .failure(error) }
        done.signal()
    }
    done.wait()
    return result
}

private class Capture: NSObject {
    let ctx: UnsafeMutableRawPointer?
    let onVideo: RcVideoCallback
    let onEnded: RcEndedCallback
    let videoQueue = DispatchQueue(label: "ripcord.capture.video")
    var frameInterval = 0.0
    var nextFrameDue = 0.0
    /// Set on videoQueue once stopping, so no callback reaches Rust after.
    var stopped = false

    init(ctx: UnsafeMutableRawPointer?, fps: Int, onVideo: RcVideoCallback, onEnded: RcEndedCallback) {
        self.ctx = ctx
        self.onVideo = onVideo
        self.onEnded = onEnded
        self.frameInterval = 1.0 / Double(max(fps, 1))
    }

    /// Half an interval of slack keeps refresh-aligned frames from slipping
    /// to the next refresh. Advance the deadline without the slack on videoQueue.
    var earliestFrameTime: Double { nextFrameDue - frameInterval / 2 }

    func deliver(_ image: CVPixelBuffer, at now: Double) {
        guard !stopped, now >= earliestFrameTime else { return }
        nextFrameDue = max(nextFrameDue, now - frameInterval) + frameInterval
        autoreleasepool { onVideo(ctx, Unmanaged.passRetained(image).toOpaque()) }
    }

    func ended() {
        videoQueue.async { [self] in
            if !stopped { onEnded(ctx) }
        }
    }

    func stop() async {}
}

private final class ScreenCapture: Capture, SCStreamOutput, SCStreamDelegate {
    private let minimumFrameInterval: CMTime
    private let videoPaused: RcVideoPaused
    private var display: (SCContentFilter, SCStreamConfiguration)?
    private var refresh: ContinuousClock.Instant? // videoQueue only
    let onAudio: RcAudioCallback
    let audioQueue = DispatchQueue(label: "ripcord.capture.audio")
    let targetFormat = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 1)!
    var stream: SCStream?
    var audioStream: SCStream?
    var appExit: DispatchSourceProcess?
    var audioStopped = false // audioQueue only
    private var pendingFrame: CVPixelBuffer? // videoQueue only
    var timer: DispatchSourceTimer?
    var audioTimer: DispatchSourceTimer?
    var pool: CVPixelBufferPool?
    var tick = 0

    init(ctx: UnsafeMutableRawPointer?, fps: Int, onVideo: RcVideoCallback, videoPaused: RcVideoPaused,
         onAudio: RcAudioCallback, onEnded: RcEndedCallback) {
        // Leave room for refreshes just short of a full interval. `deliver`
        // still paces the newest frame at the selected output rate.
        self.minimumFrameInterval = CMTime(value: 1, timescale: fps == 120 ? 132 : 120)
        self.videoPaused = videoPaused
        self.onAudio = onAudio
        super.init(ctx: ctx, fps: fps, onVideo: onVideo, onEnded: onEnded)
    }

    func start(kind: Int32, id: UInt32, width: Int, height: Int, audio: Int32, appToken: UInt32) async throws {
        // Preview and confirmation each check a fresh snapshot. Never interpret
        // an expired picker token as a native window or display ID.
        let applications = audio == 2 ? try await audioApplications() : []
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        let (picture, selected) = pickerLock.withLock { (pictures[id], audioApps[appToken]) }
        let filter: SCContentFilter
        switch (kind, picture) {
        case (kindWindow, .window(let windowID, let owner)):
            guard let window = content.windows.first(where: { $0.windowID == windowID }),
                  let app = window.owningApplication, app.processID == owner.processIdentifier,
                  !owner.isTerminated, NSRunningApplication(processIdentifier: app.processID) == owner else {
                throw fail("That window is no longer open.")
            }
            filter = SCContentFilter(desktopIndependentWindow: window)
        case (kindDisplay, .display(let displayID, let uuid)):
            guard let display = content.displays.first(where: { $0.displayID == displayID }),
                  displayUUID(displayID) == uuid else {
                throw fail("That display is no longer available.")
            }
            filter = SCContentFilter(display: display, excludingWindows: [])
        default:
            throw fail("That source is no longer available. Choose it again.")
        }
        let configuration = SCStreamConfiguration()
        configuration.width = width
        configuration.height = height
        configuration.scalesToFit = true
        configuration.minimumFrameInterval = minimumFrameInterval
        configuration.pixelFormat = pixelFormat
        configuration.queueDepth = 6
        configuration.showsCursor = true
        // Reuse the video stream only when both filters cover a whole display.
        let combined = audio == 1 && kind == kindDisplay
        configuration.capturesAudio = combined
        configuration.excludesCurrentProcessAudio = true
        configuration.sampleRate = 48_000
        configuration.channelCount = 1
        if kind == kindDisplay { display = (filter, configuration) }

        let stream = SCStream(filter: filter, configuration: configuration, delegate: self)
        self.stream = stream
        try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)
        if combined {
            try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
        } else if audio != 0 {
            guard let display = content.displays.first else { throw fail("No display for audio capture.") }
            let audioFilter: SCContentFilter
            switch audio {
            case 1:
                audioFilter = SCContentFilter(display: display, excludingWindows: [])
            case 2:
                guard let selected, !selected.isTerminated,
                      let app = applications.first(where: { $0.processID == selected.processIdentifier }),
                      app.processID != ProcessInfo.processInfo.processIdentifier,
                      app.bundleIdentifier == selected.bundleIdentifier
                else { throw fail("That audio app is no longer available.") }
                let exit = DispatchSource.makeProcessSource(identifier: app.processID, eventMask: .exit, queue: audioQueue)
                exit.setEventHandler { [weak self] in
                    self?.audioStopped = true
                    self?.ended()
                }
                exit.resume()
                appExit = exit
                guard NSRunningApplication(processIdentifier: app.processID) == selected else {
                    throw fail("That audio app has closed. Choose it again.")
                }
                audioFilter = SCContentFilter(display: display, including: [app], exceptingWindows: [])
            default:
                throw fail("Invalid audio choice.")
            }
            // This stream has no screen output. It must never supply a frame
            // in place of the window or display chosen above.
            let sound = SCStreamConfiguration()
            sound.width = 2
            sound.height = 2
            sound.minimumFrameInterval = CMTime(value: 1, timescale: 1)
            sound.capturesAudio = true
            sound.excludesCurrentProcessAudio = true
            sound.sampleRate = 48_000
            sound.channelCount = 1
            let audioStream = SCStream(filter: audioFilter, configuration: sound, delegate: self)
            self.audioStream = audioStream
            try audioStream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
            try await audioStream.startCapture()
        }
        try await stream.startCapture()
    }

    /// A moving box and stripes on a gradient, drawn into pooled NV12 buffers
    /// on a timer, for tests and runs without Screen Recording or a display.
    func startSynthetic(width: Int, height: Int, fps: Int, audio: Bool) {
        let attributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: pixelFormat,
            kCVPixelBufferWidthKey: width,
            kCVPixelBufferHeightKey: height,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
        ]
        CVPixelBufferPoolCreate(nil, nil, attributes as CFDictionary, &pool)
        let timer = DispatchSource.makeTimerSource(flags: .strict, queue: videoQueue)
        timer.schedule(deadline: .now(), repeating: .nanoseconds(1_000_000_000 / max(fps, 1)), leeway: .microseconds(500))
        timer.setEventHandler { [weak self] in self?.drawSyntheticFrame(width: width, height: height) }
        timer.resume()
        self.timer = timer
        if audio {
            // Six complete cycles per 10 ms chunk, distinct from the fake mic.
            let tone = (0..<480).map { Float(sin(Double($0) * .pi / 40) * 0.3) }
            let sound = DispatchSource.makeTimerSource(queue: videoQueue)
            sound.schedule(deadline: .now(), repeating: .milliseconds(10))
            sound.setEventHandler { [weak self] in
                guard let self, !self.stopped else { return }
                self.onAudio(self.ctx, tone, tone.count)
            }
            sound.resume()
            audioTimer = sound
        }
    }

    private func drawSyntheticFrame(width: Int, height: Int) {
        guard let pool, !stopped else { return }
        var buffer: CVPixelBuffer?
        guard CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer) == kCVReturnSuccess, let buffer else { return }
        tick += 1
        CVPixelBufferLockBaseAddress(buffer, [])
        let luma = CVPixelBufferGetBaseAddressOfPlane(buffer, 0)!.assumingMemoryBound(to: UInt8.self)
        let lumaStride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0)
        let chroma = CVPixelBufferGetBaseAddressOfPlane(buffer, 1)!
        let chromaStride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 1)
        let box = min(240, width / 4, height / 4)
        let boxX = (tick * 12) % max(1, width - box)
        let boxY = (tick * 7) % max(1, height - box)
        for row in 0..<height {
            let line = luma + row * lumaStride
            memset(line, Int32(40 + row * 160 / height), width)
            if row >= boxY && row < boxY + box { memset(line + boxX, 235, box) }
        }
        memset(chroma, 128, chromaStride * height / 2)
        CVPixelBufferUnlockBaseAddress(buffer, [])
        autoreleasepool { onVideo(ctx, Unmanaged.passRetained(buffer).toOpaque()) }
    }

    // A display can go idle under the picker. Never save a paused image for
    // later: wait for the compositor drain, then sample the original filter.
    private func refreshDisplay(after delay: DispatchTimeInterval = .milliseconds(100)) {
        let ticket = ContinuousClock.now
        refresh = ticket
        videoQueue.asyncAfter(deadline: .now() + delay) { [weak self] in
            guard let self, !self.stopped, self.refresh == ticket, let (filter, config) = self.display else { return }
            let start = ContinuousClock.now
            if self.videoPaused(self.ctx) {
                self.refreshDisplay()
                return
            }
            SCScreenshotManager.captureSampleBuffer(contentFilter: filter, configuration: config) { [weak self] sample, _ in
                self?.videoQueue.async { [weak self] in
                    guard let self, !self.stopped, self.refresh == ticket else { return }
                    self.refresh = nil
                    if self.videoPaused(self.ctx) {
                        self.refreshDisplay()
                        return
                    }
                    // A second picker could have opened and finished its entire
                    // 500 ms drain during a slow request. Discard ambiguous shots.
                    guard start.duration(to: .now) < .milliseconds(500), let image = sample?.imageBuffer else {
                        self.refreshDisplay(after: .seconds(1))
                        return
                    }
                    // Use the stream's elapsed deadline, not a screenshot timestamp.
                    self.deliver(image, at: self.nextFrameDue)
                }
            }
        }
    }

    override func deliver(_ image: CVPixelBuffer, at now: Double) {
        guard !stopped else { return }
        if display != nil && videoPaused(ctx) {
            pendingFrame = nil
            if refresh == nil { refreshDisplay() }
            return
        }
        refresh = nil // A new stream frame supersedes any outstanding screenshot.
        guard now < earliestFrameTime else {
            pendingFrame = nil
            super.deliver(image, at: now)
            return
        }

        // ScreenCaptureKit sends no more images once the screen is still.
        // Keep only the newest change and schedule one wakeup per deadline.
        if pendingFrame == nil {
            let due = nextFrameDue
            videoQueue.asyncAfter(deadline: .now() + (due - now)) { [weak self] in
                // A refresh may have advanced the deadline and queued a new frame.
                guard let self, self.nextFrameDue == due, let image = self.pendingFrame else { return }
                self.deliver(image, at: due)
            }
        }
        pendingFrame = image
    }

    override func stop() async {
        videoQueue.sync {
            stopped = true
            pendingFrame = nil
        }
        audioQueue.sync { audioStopped = true }
        appExit?.cancel()
        if let audioStream {
            try? await audioStream.stopCapture()
            try? audioStream.removeStreamOutput(self, type: .audio)
            self.audioStream = nil
        }
        if let stream {
            try? await stream.stopCapture()
            try? stream.removeStreamOutput(self, type: .screen)
            try? stream.removeStreamOutput(self, type: .audio)
            self.stream = nil
        }
        timer?.cancel()
        audioTimer?.cancel()
        // Drain both queues so no callback runs after Rust frees `ctx`.
        videoQueue.sync {}
        audioQueue.sync {}
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        ended()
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
            deliver(image, at: CMSampleBufferGetPresentationTimeStamp(sampleBuffer).seconds)
        case .audio:
            guard !audioStopped else { return }
            do {
                let converted = try convert(sampleBuffer: sampleBuffer)
                guard let samples = converted.floatChannelData?.pointee else { return }
                onAudio(ctx, samples, Int(converted.frameLength))
            } catch {
                fputs("[ripcordmedia] \(error)\n", stderr)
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
        else { throw fail("missing audio format") }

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
        else { throw fail("audio buffer list \(status)") }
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
        else { throw fail("audio converter") }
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

private final class CameraCapture: Capture, AVCaptureVideoDataOutputSampleBufferDelegate {
    let session = AVCaptureSession()

    func start(uniqueID: String, width: Int, height: Int, fps: Int) throws {
        if AVCaptureDevice.authorizationStatus(for: .video) == .notDetermined {
            let done = DispatchSemaphore(value: 0)
            AVCaptureDevice.requestAccess(for: .video) { _ in done.signal() }
            done.wait()
        }
        guard AVCaptureDevice.authorizationStatus(for: .video) == .authorized else {
            throw fail("Ripcord needs camera access in System Settings, Privacy & Security, Camera.")
        }
        guard let device = uniqueID.isEmpty ? AVCaptureDevice.default(for: .video) : AVCaptureDevice(uniqueID: uniqueID)
        else { throw fail("That camera is no longer available. Choose another camera in Settings > Voice & video.") }
        let input = try AVCaptureDeviceInput(device: device)
        session.beginConfiguration()
        guard session.canAddInput(input) else { throw fail("The camera is in use.") }
        session.addInput(input)
        if session.canSetSessionPreset(.hd1280x720) { session.sessionPreset = .hd1280x720 }
        let output = AVCaptureVideoDataOutput()
        // The output scales to the requested size, in the NV12 format the
        // encoder takes without a copy.
        output.videoSettings = [
            kCVPixelBufferPixelFormatTypeKey as String: pixelFormat,
            kCVPixelBufferWidthKey as String: width,
            kCVPixelBufferHeightKey as String: height,
        ]
        output.alwaysDiscardsLateVideoFrames = true
        output.setSampleBufferDelegate(self, queue: videoQueue)
        guard session.canAddOutput(output) else { throw fail("The camera cannot deliver video.") }
        session.addOutput(output)
        session.commitConfiguration()
        NotificationCenter.default.addObserver(
            self, selector: #selector(wasInterrupted), name: .AVCaptureSessionRuntimeError, object: session)
        session.startRunning()
    }

    @objc func wasInterrupted(_ notification: Notification) {
        ended()
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard let image = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        deliver(image, at: CMSampleBufferGetPresentationTimeStamp(sampleBuffer).seconds)
    }

    override func stop() async {
        videoQueue.sync { stopped = true }
        NotificationCenter.default.removeObserver(self)
        session.stopRunning()
        videoQueue.sync {}
    }
}

/// Lists displays (kind 0), windows (kind 1) and audio apps (kind 3) by
/// calling `onSource` for each. The last argument is the matching audio app
/// token for a window, or zero. Returns false when ScreenCaptureKit refuses,
/// as it does without Screen Recording permission.
@_cdecl("rc_list_sources")
public func rcListSources(_ ctx: UnsafeMutableRawPointer?, _ onSource: RcSourceCallback) -> Bool {
    let ownPID = ProcessInfo.processInfo.processIdentifier
    // Pin launches before either ScreenCaptureKit query. A PID recycled
    // between the on-screen and all-app snapshots cannot link two apps.
    var launches: [pid_t: NSRunningApplication] = [:]
    for app in NSWorkspace.shared.runningApplications {
        let pid = app.processIdentifier
        if pid > 0 && pid != ownPID { launches[pid] = app }
    }
    func launch(_ app: SCRunningApplication) -> NSRunningApplication? {
        guard !app.applicationName.isEmpty, let running = launches[app.processID], !running.isTerminated,
              NSRunningApplication(processIdentifier: app.processID) == running else { return nil }
        return running
    }
    let result = blocking {
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        // A failed audio query should still leave the pictures available.
        return (content, (try? await audioApplications()) ?? [])
    }
    return pickerLock.withLock {
        pictures.removeAll()
        audioApps.removeAll()
        guard case .success(let (content, apps)) = result else { return false }
        var owners: [pid_t: UInt32] = [:]
        for app in apps {
            guard let running = launch(app), running.activationPolicy == .regular,
                  running.bundleIdentifier == app.bundleIdentifier, let token = nextToken()
            else { continue }
            audioApps[token] = running
            owners[app.processID] = token
            let name = "\(app.applicationName) (\(app.processID))"
            name.withCString { onSource(ctx, kindAudioApp, token, $0, 0) }
        }
        for (index, display) in content.displays.enumerated() {
            guard let uuid = displayUUID(display.displayID), let token = nextToken() else { continue }
            pictures[token] = .display(display.displayID, uuid)
            let name = "Screen \(index + 1) (\(display.width)×\(display.height))"
            name.withCString { onSource(ctx, kindDisplay, token, $0, 0) }
        }
        for window in content.windows {
            guard window.windowLayer == 0, window.frame.width >= 64, window.frame.height >= 64,
                  let app = window.owningApplication, let running = launch(app), let token = nextToken()
            else { continue }
            pictures[token] = .window(window.windowID, running)
            let title = window.title.map { $0.isEmpty ? app.applicationName : "\(app.applicationName): \($0)" }
                ?? app.applicationName
            let owner = running.bundleIdentifier == app.bundleIdentifier ? owners[app.processID] : nil
            title.withCString { onSource(ctx, kindWindow, token, $0, owner ?? 0) }
        }
        return true
    }
}

/// Resolve voice_bench's --share-window against the same listing as its audio.
@_cdecl("rc_window_token")
public func rcWindowToken(_ windowID: CGWindowID) -> UInt32 {
    pickerLock.withLock {
        pictures.first { _, picture in
            guard case .window(let id, _) = picture else { return false }
            return id == windowID
        }?.key ?? 0
    }
}

/// Lists cameras by unique id and name.
@_cdecl("rc_list_cameras")
public func rcListCameras(_ ctx: UnsafeMutableRawPointer?, _ onCamera: RcCameraCallback) {
    let discovery = AVCaptureDevice.DiscoverySession(
        deviceTypes: [.builtInWideAngleCamera, .external, .continuityCamera],
        mediaType: .video, position: .unspecified)
    for device in discovery.devices {
        device.uniqueID.withCString { id in
            device.localizedName.withCString { name in onCamera(ctx, id, name) }
        }
    }
}

/// Starts sharing a display, a window, or the synthetic source (kind 0, 1, 2)
/// scaled to fit `width`×`height`, at up to `fps`. Returns a handle, or nil
/// after writing the reason to `errorOut` (`errorLen` bytes, NUL-terminated).
/// Blocks until capture starts, so call it off the main thread.
@_cdecl("rc_capture_start")
public func rcCaptureStart(
    _ kind: Int32, _ id: UInt32, _ width: Int32, _ height: Int32, _ fps: Int32, _ audio: Int32, _ appToken: UInt32,
    _ ctx: UnsafeMutableRawPointer?, _ onVideo: RcVideoCallback, _ videoPaused: RcVideoPaused,
    _ onAudio: RcAudioCallback, _ onEnded: RcEndedCallback, _ errorOut: UnsafeMutablePointer<CChar>, _ errorLen: Int
) -> UnsafeMutableRawPointer? {
    let capture = ScreenCapture(ctx: ctx, fps: Int(fps), onVideo: onVideo, videoPaused: videoPaused,
                                onAudio: onAudio, onEnded: onEnded)
    if kind == kindSynthetic {
        capture.startSynthetic(width: Int(width), height: Int(height), fps: Int(fps), audio: audio != 0)
        return Unmanaged.passRetained(capture).toOpaque()
    }
    let result = blocking {
        try await capture.start(kind: kind, id: id, width: Int(width), height: Int(height), audio: audio, appToken: appToken)
    }
    if case .failure(let failure) = result {
        // Either stream may already be delivering callbacks into Rust.
        _ = blocking { await capture.stop() }
        strlcpy(errorOut, failure.localizedDescription, errorLen)
        return nil
    }
    return Unmanaged.passRetained(capture).toOpaque()
}

/// Starts the camera with `uniqueID` (empty for the default) at
/// `width`×`height`. Same contract as rc_capture_start.
@_cdecl("rc_camera_start")
public func rcCameraStart(
    _ uniqueID: UnsafePointer<CChar>, _ width: Int32, _ height: Int32, _ fps: Int32,
    _ ctx: UnsafeMutableRawPointer?, _ onVideo: RcVideoCallback, _ onEnded: RcEndedCallback,
    _ errorOut: UnsafeMutablePointer<CChar>, _ errorLen: Int
) -> UnsafeMutableRawPointer? {
    let capture = CameraCapture(ctx: ctx, fps: Int(fps), onVideo: onVideo, onEnded: onEnded)
    do {
        try capture.start(uniqueID: String(cString: uniqueID), width: Int(width), height: Int(height), fps: Int(fps))
    } catch {
        strlcpy(errorOut, error.localizedDescription, errorLen)
        return nil
    }
    return Unmanaged.passRetained(capture).toOpaque()
}

/// Stops a capture from either start function. No callback runs after this
/// returns.
@_cdecl("rc_capture_stop")
public func rcCaptureStop(_ handle: UnsafeMutableRawPointer) {
    let capture = Unmanaged<Capture>.fromOpaque(handle).takeRetainedValue()
    _ = blocking { await capture.stop() }
}
