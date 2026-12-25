import Foundation

/// Only the extension can claim a picker request. Only the call can approve
/// that specific claim. A second broadcast cannot reuse either transition.
struct BroadcastTicket: Sendable {
    static var container: URL? {
        guard let group = Bundle.main.infoDictionary?["RTCAppGroupIdentifier"] as? String else { return nil }
        return FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)
    }

    let directory: URL
    let id: UUID
    private var request: URL { directory.appendingPathComponent("screen-request") }
    private var ready: URL { directory.appendingPathComponent("ready-\(id)") }
    private var live: URL { directory.appendingPathComponent("live-\(id)") }
    var claimed: Bool { FileManager.default.fileExists(atPath: ready.path) }
    // If the app is killed, the upload extension must also stop, even when
    // ReplayKit is sending no samples and the socket never connected.
    var approved: Bool { Self.fresh(live, for: 10) }

    private static func fresh(_ url: URL, for seconds: TimeInterval) -> Bool {
        guard let modified = try? url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate else { return false }
        return (0...seconds).contains(-modified.timeIntervalSinceNow)
    }

    func offer() throws {
        try Data(id.uuidString.utf8).write(to: request, options: .atomic)
    }

    static func claim(in directory: URL) throws -> Self {
        let url = directory.appendingPathComponent("screen-request")
        guard fresh(url, for: 30), let id = UUID(uuidString: try String(contentsOf: url, encoding: .utf8))
        else { throw CocoaError(.fileReadCorruptFile) }
        let ticket = Self(directory: directory, id: id)
        try FileManager.default.moveItem(at: url, to: ticket.ready)
        return ticket
    }

    func approve() throws {
        try FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: ready.path)
        try FileManager.default.moveItem(at: ready, to: live)
    }

    func renew() throws {
        try FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: live.path)
    }

    func end() {
        if (try? String(contentsOf: request, encoding: .utf8)) == id.uuidString {
            try? FileManager.default.removeItem(at: request)
        }
        try? FileManager.default.removeItem(at: ready)
        try? FileManager.default.removeItem(at: live)
    }
}
