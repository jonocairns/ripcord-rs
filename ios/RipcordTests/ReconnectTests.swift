import XCTest

@testable import Ripcord

final class ReconnectTests: XCTestCase {
    @MainActor
    func testQuickRecoveryCancelsTheWarningAndDisconnectCue() async throws {
        let environment = ProcessInfo.processInfo.environment
        let control = URL(fileURLWithPath: try XCTUnwrap(environment["RIPCORD_CONTROL_DIR"]))
        let down = control.appendingPathComponent("proxy-down")
        let store = KeychainStore(service: UUID().uuidString)
        let session = SessionModel(store: store)
        defer {
            InteractionSounds.onPlay = nil
            try? FileManager.default.removeItem(at: down)
            session.client?.close()
            try? store.clear()
        }
        session.serverURL = try XCTUnwrap(environment["RIPCORD_PROXY_URL"])
        session.identity = "ios-resume-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn()
        let client = try XCTUnwrap(session.client, session.errorMessage ?? "sign-in failed")
        let generation = client.generation()
        var disconnects = 0
        InteractionSounds.onPlay = { if $0 == .disconnect { disconnects += 1 } }

        try Data().write(to: down)
        for _ in 0..<100 where session.status == .connected {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(session.status, .reconnecting)
        XCTAssertFalse(session.showsReconnectWarning)
        try FileManager.default.removeItem(at: down)

        // Wait past the original warning deadline, even if the retry was quick.
        try await Task.sleep(for: .milliseconds(2300))
        XCTAssertGreaterThan(client.generation(), generation)
        XCTAssertEqual(session.status, .connected)
        XCTAssertFalse(session.showsReconnectWarning)
        XCTAssertEqual(disconnects, 0)
    }
}
