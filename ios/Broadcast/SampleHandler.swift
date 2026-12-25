import LiveKit
import ReplayKit
import os

/// LKSampleHandler's ReplayKit callbacks aren't open in 2.21. Keep the
/// system lifecycle here and give its uploader only approved video samples.
final class SampleHandler: RPBroadcastSampleHandler, @unchecked Sendable {
    private let uploader = OSAllocatedUnfairLock<LKSampleHandler?>(initialState: nil)
    private var ticket: BroadcastTicket?
    private var monitor: Task<Void, Error>?

    override func broadcastStarted(withSetupInfo setupInfo: [String: NSObject]?) {
        LiveKitSDK.disableLogging()
        guard let directory = BroadcastTicket.container,
              let ticket = try? BroadcastTicket.claim(in: directory) else {
            finish("Start screen sharing from a Ripcord call.")
            return
        }
        self.ticket = ticket
        monitor = Task { [weak self] in
            let deadline = ContinuousClock.now + .seconds(30)
            while ticket.claimed, .now < deadline { try await Task.sleep(for: .milliseconds(200)) }
            if ticket.approved {
                self?.uploader.withLock { if !Task.isCancelled { $0 = LKSampleHandler() } }
                while ticket.approved { try await Task.sleep(for: .milliseconds(200)) }
            }
            try Task.checkCancellation()
            self?.uploader.withLock { $0 = nil }
            ticket.end()
            self?.finish("Screen sharing ended in Ripcord.")
        }
    }

    override func processSampleBuffer(_ sampleBuffer: CMSampleBuffer, with type: RPSampleBufferType) {
        guard type == .video else { return }
        uploader.withLock { $0 }?.processSampleBuffer(sampleBuffer, with: .video)
    }

    override func broadcastPaused() {
        broadcastFinished()
        finish("Screen sharing was interrupted. Start again in Ripcord.")
    }

    override func broadcastFinished() {
        monitor?.cancel()
        uploader.withLock { $0 = nil }
        ticket?.end()
    }

    private func finish(_ message: String) {
        finishBroadcastWithError(NSError(domain: RPRecordingErrorDomain, code: 1,
                                         userInfo: [NSLocalizedDescriptionKey: message]))
    }
}
