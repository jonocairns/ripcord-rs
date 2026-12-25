import Foundation
import LiveKit
import Observation

@MainActor
@Observable
final class CallScreen {
    enum Phase { case idle, picking, confirming, starting, live, stopping }
    private(set) var phase = Phase.idle
    private(set) var notice: String?
    var sharing: Bool { phase == .starting || phase == .live }
    @ObservationIgnored private var ticket: BroadcastTicket?
    @ObservationIgnored private var deadline = ContinuousClock.now
    @ObservationIgnored private var trace: VoiceTrace?
    @ObservationIgnored private var start: Task<Void, Never>?
    @ObservationIgnored private var input: LocalVideoTrack?
    @ObservationIgnored private var output: LocalVideoTrack?
    @ObservationIgnored private var relay: VideoRelay?
    #if DEBUG && targetEnvironment(simulator)
        @ObservationIgnored private var generator: Task<Void, Never>?
    #endif

    static let directory: URL? = {
        #if targetEnvironment(simulator)
            #if DEBUG
                if let path = ProcessInfo.processInfo.environment["RIPCORD_SYNTHETIC_SCREEN"] {
                    return URL(fileURLWithPath: path)
                }
            #endif
            return nil
        #else
            guard let expected = Bundle.main.infoDictionary?["RTCScreenSharingExtension"] as? String,
                  let plugin = Bundle.main.builtInPlugInsURL?.appendingPathComponent("Broadcast.appex"),
                  Bundle(url: plugin)?.bundleIdentifier == expected,
                  ScreenShareCaptureOptions.defaultToBroadcastExtension else { return nil }
            return BroadcastTicket.container
        #endif
    }()

    func request(trace: VoiceTrace?) {
        guard phase == .idle, let directory = Self.directory else { return }
        let ticket = BroadcastTicket(directory: directory, id: UUID())
        self.ticket = ticket
        self.trace = trace
        notice = nil
        phase = .picking
        deadline = .now + .seconds(30)
        do {
            try ticket.offer()
            #if DEBUG && targetEnvironment(simulator)
                _ = try BroadcastTicket.claim(in: directory)
            #else
                BroadcastManager.shared.requestActivation()
            #endif
        } catch {
            trace?.record(step: .captureFailed)
            self.trace = nil
            stop()
            notice = "Couldn’t start the iOS broadcast. Try again."
        }
    }

    // The picker has no cancellation callback. An extension start is never
    // consent: wait for a separate tap in this call after iOS confirmation.
    func checkBroadcast() {
        guard let ticket else { return }
        switch phase {
        case .picking, .confirming:
            if phase == .picking && ticket.claimed {
                // Give the warning its own window, just inside the extension's
                // 30 seconds from claim, regardless of time spent in the picker.
                phase = .confirming
                deadline = .now + .seconds(28)
            } else if .now >= deadline {
                trace?.record(step: .captureTimeout)
                trace = nil
                stop()
                notice = "Screen sharing timed out. Start again to share."
            } else if phase == .confirming && !ticket.claimed { stop(interrupted: true) }
        case .starting, .live:
            if !ticket.approved || (phase == .live && input?.capturer.captureState != .started) {
                stop(interrupted: true)
            } else if .now >= deadline {
                do { try ticket.renew() } catch { stop(interrupted: true) }
                deadline = .now + .seconds(2)
            }
        case .idle, .stopping: break
        }
    }

    func confirm(in room: Room) {
        checkBroadcast()
        guard phase == .confirming, let ticket else { return }
        phase = .starting
        do { try ticket.approve() } catch { stop(interrupted: true); return }
        deadline = .now + .seconds(2)
        trace?.record(step: .allowed)
        start = Task {
            let local = room.localParticipant
            let publication = local.localVideoTracks.first { $0.source == .screenShareVideo }
            var publishing = false
            do {
                try Task.checkCancellation()
                // Only the buffer is eligible for SDK republish. It cannot
                // open a socket to this or any later ReplayKit broadcast.
                let sender: LocalVideoTrack
                if let existing = publication?.track as? LocalVideoTrack {
                    sender = existing
                } else {
                    sender = await LocalVideoTrack.createBufferTrack()
                }
                guard let buffer = sender.capturer as? BufferCapturer else { throw LiveKitError(.invalidState) }
                #if DEBUG && targetEnvironment(simulator)
                    let source = await LocalVideoTrack.createBufferTrack()
                    try Task.checkCancellation()
                    generator = syntheticCamera(source, lens: .back)
                #else
                    let source = await LocalVideoTrack.createBroadcastScreenCapturerTrack(
                        options: ScreenShareCaptureOptions(appAudio: false, useBroadcastExtension: true, useScreenCaptureKit: false))
                #endif
                try Task.checkCancellation()
                input = source
                output = sender
                let relay = VideoRelay(buffer)
                self.relay = relay
                source.add(videoRenderer: relay)
                try await source.start()
                // LiveKit guesses broadcast dimensions before a single frame
                // arrives. Only the receiving buffer proves capture worked.
                let until = ContinuousClock.now + .seconds(8)
                while buffer.dimensions == nil, .now < until { try await Task.sleep(for: .milliseconds(50)) }
                try Task.checkCancellation()
                guard buffer.dimensions != nil, ticket.approved else { throw LiveKitError(.invalidState) }
                trace?.record(step: .captured)
                publishing = true
                if let publication {
                    try await publication.unmute()
                } else {
                    try await local.publish(videoTrack: sender, options: VideoPublishOptions(simulcast: false, preferredCodec: .h264))
                }
                try Task.checkCancellation()
                phase = .live
                trace?.record(step: .published)
            } catch {
                guard !Task.isCancelled else { return }
                trace?.record(step: publishing ? .publishFailed : .captureFailed)
                stop()
                notice = "Couldn’t share your screen. Try again."
            }
        }
    }

    func cancelPending() {
        if phase == .picking || phase == .confirming { stop() }
    }

    func stop(interrupted: Bool = false) {
        if !interrupted { notice = nil }
        guard let ticket else { return }
        ticket.end()
        self.ticket = nil
        if interrupted {
            trace?.record(step: .interrupted)
            notice = "Screen sharing stopped. Start again to share."
        } else if !sharing {
            trace?.record(step: .captureCancelled)
        }
        trace = nil
        start?.cancel()
        #if DEBUG && targetEnvironment(simulator)
            generator?.cancel()
            generator = nil
        #endif
        if let relay { input?.remove(videoRenderer: relay) }
        relay = nil
        phase = .stopping
        Task { [input, output, start] in
            async let stopped: Void? = try? input?.stop()
            try? await output?.mute()
            await start?.value
            if output?.isMuted == false { try? await output?.mute() }
            _ = await stopped
            phase = .idle
        }
        start = nil
        input = nil
        output = nil
    }
}
