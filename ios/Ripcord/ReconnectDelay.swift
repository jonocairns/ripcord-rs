import Foundation

/// One deadline per outage. New snapshots and scene changes must not keep
/// pushing it back. A call can still be recovering after chat is online.
@MainActor
final class ReconnectDelay {
    private var task: Task<Void, Never>?

    func start(_ warn: @escaping () -> Void) {
        guard task == nil else { return }
        task = Task {
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled { warn() }
        }
    }

    func reset() {
        task?.cancel()
        task = nil
    }
}
