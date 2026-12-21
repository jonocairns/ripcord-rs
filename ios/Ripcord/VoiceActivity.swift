import ActivityKit
import Foundation
import os

/// One local activity per call, independent of the lifetime of its media room.
@MainActor
final class VoiceActivity {
    private typealias Call = Activity<VoiceAttributes>
    private var activityID: String?
    private var latest: ActivityContent<VoiceAttributes.ContentState>?
    private var pending: Task<Void, Never>?

    static func endPreviousCalls() {
        // Voice calls don't survive a process restart, but activities can.
        for activity in Call.activities {
            end(activity.id, after: nil)
        }
    }

    // Activity isn't Sendable. Resolve the ID on the executor doing the work.
    private static func end(_ id: String, after pending: Task<Void, Never>?) {
        Task.detached {
            await pending?.value
            let activity = Call.activities.first { $0.id == id }
            await activity?.end(nil, dismissalPolicy: .immediate)
        }
    }

    func show(_ state: VoiceAttributes.ContentState) {
        guard state != latest?.state else { return }
        let starting = latest == nil
        let content = ActivityContent(state: state, staleDate: nil)
        latest = content
        if starting {
            startIfNeeded()
        } else if let activityID {
            // A slow update mustn't overwrite a newer mute or reconnect state.
            pending = Task.detached { [pending] in
                await pending?.value
                let activity = Call.activities.first { $0.id == activityID }
                await activity?.update(content)
            }
        }
    }

    // A join can finish after locking the phone. Only retry failed requests
    // on foregrounding, never a successfully started activity the user hid.
    func startIfNeeded() {
        guard activityID == nil, let latest, ActivityAuthorizationInfo().areActivitiesEnabled else { return }
        do {
            activityID = try Call.request(attributes: VoiceAttributes(), content: latest).id
        } catch {
            Logger(subsystem: "nz.ripcord", category: "voice")
                .error("starting voice activity failed: \((error as NSError).code)")
        }
    }

    func end() {
        latest = nil
        guard let activityID else { return }
        Self.end(activityID, after: pending)
        self.activityID = nil
        pending = nil
    }
}
