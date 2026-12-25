import AVFoundation
import LiveKit
import Observation

/// LiveKit may restart a published track during a full reconnect. Only give
/// it a buffer track: the device belongs to the user's explicit camera action.
@MainActor
@Observable
final class CallCamera {
    private(set) var position: AVCaptureDevice.Position?
    private(set) var preview: LocalVideoTrack?
    private(set) var error: String?
    private(set) var interrupted = false
    private(set) var busy = false
    @ObservationIgnored private var change: Task<Void, Never>?
    @ObservationIgnored private var input: LocalVideoTrack?
    @ObservationIgnored private var sending: LocalVideoTrack?
    @ObservationIgnored private var relay: CameraRelay?
    @ObservationIgnored private var action: VoiceTrace?
    #if DEBUG && targetEnvironment(simulator)
        @ObservationIgnored private var generator: Task<Void, Never>?
    #endif

    func share(_ lens: AVCaptureDevice.Position, in room: Room, trace: VoiceTrace?) {
        guard !busy, position != lens else { return }
        position = lens
        busy = true
        error = nil
        interrupted = false
        action = trace
        change = Task {
            defer { if !Task.isCancelled { busy = false; change = nil } }
            let local = room.localParticipant
            let publication = local.localVideoTracks.first { $0.source == .camera }
            var publishing = false
            do {
                guard await authorized() else {
                    guard !Task.isCancelled else { return }
                    trace?.record(step: .denied)
                    stop()
                    error = "Camera access is off. Allow it in Settings to share video."
                    return
                }
                try Task.checkCancellation()
                trace?.record(step: .allowed)
                if let input {
                    try await flip(input, to: lens)
                    try Task.checkCancellation()
                    trace?.record(step: .applied)
                    return
                }
                let output: LocalVideoTrack
                if let existing = publication?.track as? LocalVideoTrack {
                    output = existing
                } else {
                    output = await LocalVideoTrack.createBufferTrack(
                        name: Track.cameraName, source: .camera,
                        options: BufferCaptureOptions(dimensions: .h720_169, fps: 30))
                }
                guard let buffer = output.capturer as? BufferCapturer else { throw LiveKitError(.invalidState) }
                let source = try await makeInput(lens)
                try Task.checkCancellation()
                let relay = CameraRelay(buffer)
                self.relay = relay
                input = source
                source.add(videoRenderer: relay)
                try await source.start()
                try Task.checkCancellation()
                trace?.record(step: .captured)
                publishing = true
                sending = output
                if let publication {
                    try await publication.unmute()
                } else {
                    try await local.publish(videoTrack: output, options: VideoPublishOptions(simulcast: false, preferredCodec: .h264))
                }
                try Task.checkCancellation()
                preview = output
                trace?.record(step: .published)
            } catch {
                guard !Task.isCancelled else { return }
                trace?.record(step: publishing ? .publishFailed : .captureFailed)
                stop()
                self.error = publishing ? "Couldn’t share video. Try again." : "Couldn’t use that camera. Try another one."
            }
        }
    }

    func stop(interrupted: Bool = false) {
        if !interrupted {
            error = nil
            self.interrupted = false
        }
        guard position != nil else { return }
        if interrupted {
            action?.record(step: .interrupted)
            self.interrupted = true
        }
        action = nil
        position = nil
        change?.cancel()
        #if DEBUG && targetEnvironment(simulator)
            generator?.cancel()
            generator = nil
        #endif
        if let relay { input?.remove(videoRenderer: relay) }
        relay = nil
        busy = true
        // LiveKit republishes unmuted tracks serially. Mute the buffer
        // without waiting for device shutdown or a flip, so a frameless
        // camera can't hold up the mic. A pending start can still unmute.
        Task { [sending, input, change, preview] in
            async let stopped: Void? = try? input?.stop()
            try? await preview?.mute()
            await change?.value
            if preview == nil { try? await sending?.mute() }
            _ = await stopped
            if input?.capturer.captureState == .started { _ = try? await input?.capturer.stopCapture() }
            busy = false
        }
        preview = nil
        sending = nil
        input = nil
        change = nil
    }

    private func authorized() async -> Bool {
        #if DEBUG && targetEnvironment(simulator)
            if let mode = ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_CAMERA"] { return mode == "1" }
        #endif
        return await AVCaptureDevice.requestAccess(for: .video)
    }

    private func makeInput(_ lens: AVCaptureDevice.Position) async throws -> LocalVideoTrack {
        #if DEBUG && targetEnvironment(simulator)
            if ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_CAMERA"] == "1" {
                let source = await LocalVideoTrack.createBufferTrack(name: Track.cameraName, source: .camera)
                try Task.checkCancellation()
                generator = syntheticCamera(source, lens: lens)
                return source
            }
        #endif
        return await LocalVideoTrack.createCameraTrack(options: try await options(lens))
    }

    private func flip(_ source: LocalVideoTrack, to lens: AVCaptureDevice.Position) async throws {
        #if DEBUG && targetEnvironment(simulator)
            if source.capturer is BufferCapturer {
                generator?.cancel()
                generator = syntheticCamera(source, lens: lens)
                return
            }
        #endif
        guard let camera = source.capturer as? CameraCapturer else { throw LiveKitError(.invalidState) }
        let next = try await options(lens)
        try Task.checkCancellation()
        try await camera.set(options: next)
    }

    // Position alone lets the SDK fall back to a different lens.
    private func options(_ lens: AVCaptureDevice.Position) async throws -> CameraCaptureOptions {
        guard let device = try await CameraCapturer.captureDevices().first(where: { $0.position == lens }) else {
            throw LiveKitError(.deviceNotFound)
        }
        return CameraCaptureOptions(device: device, position: lens)
    }
}

private final class CameraRelay: NSObject, VideoRenderer, Sendable {
    let buffer: BufferCapturer
    init(_ buffer: BufferCapturer) { self.buffer = buffer }
    @MainActor var isAdaptiveStreamEnabled: Bool { false }
    @MainActor var adaptiveStreamSize: CGSize { .zero }

    func render(frame: VideoFrame) {
        if let pixels = frame.toCVPixelBuffer() {
            buffer.capture(pixels, timeStampNs: frame.timeStampNs, rotation: frame.rotation)
        }
    }
}
