import ActivityKit
import XCTest

@testable import Ripcord

final class VoiceActivityTests: XCTestCase {
    /// Run inside the app so the test can read the activity iOS actually holds.
    @MainActor
    func testVoiceActivityFollowsTheCall() async throws {
        let environment = ProcessInfo.processInfo.environment
        let control = URL(fileURLWithPath: try XCTUnwrap(environment["RIPCORD_CONTROL_DIR"]))
        let down = control.appendingPathComponent("proxy-down")
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        session.serverURL = try XCTUnwrap(environment["RIPCORD_PROXY_URL"])
        session.identity = "ios-call-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn(mode: .register)
        let voice = try XCTUnwrap(session.voice, session.errorMessage ?? "sign-in failed")
        var disconnects = 0
        InteractionSounds.onPlay = { if $0 == .disconnect { disconnects += 1 } }
        defer {
            InteractionSounds.onPlay = nil
            try? FileManager.default.removeItem(at: down)
            voice.close()
        }

        typealias Call = Activity<VoiceAttributes>
        func expect(_ state: VoiceAttributes.ContentState?) async throws {
            let expected = [state].compactMap { $0 }
            let deadline = ContinuousClock.now + .seconds(15)
            while Call.activities.map(\.content.state) != expected, ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(100))
            }
            XCTAssertEqual(Call.activities.map(\.content.state), expected)
        }

        let channel = try XCTUnwrap(session.state?.channels.first { $0.name == "General Voice" })
        await voice.join(channel.id)
        XCTAssertEqual(voice.channelId, channel.id, voice.errorMessage ?? "join failed")
        let connected = VoiceAttributes.ContentState(channel: channel.name, reconnecting: false, muted: false)
        let muted = VoiceAttributes.ContentState(channel: channel.name, reconnecting: false, muted: true)
        try await expect(connected)
        let id = try XCTUnwrap(Call.activities.first?.id)
        voice.toggleMute()
        try await expect(muted)

        // Audio keeps the call running while locked. The cue and Live Activity
        // must not wait for the user to return to the app.
        session.backgrounded = true
        try Data().write(to: down)
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(session.status, .reconnecting)
        XCTAssertFalse(voice.showsReconnecting)
        XCTAssertEqual(Call.activities.first?.content.state, muted)
        XCTAssertEqual(disconnects, 0)
        try await expect(.init(channel: channel.name, reconnecting: true, muted: true))
        XCTAssertTrue(voice.showsReconnecting)
        XCTAssertTrue(session.showsReconnectWarning)
        XCTAssertEqual(disconnects, 1)
        session.backgrounded = false
        XCTAssertTrue(session.showsReconnectWarning)
        XCTAssertTrue(voice.showsReconnecting)

        // Recover offscreen. The next interruption has its own grace period.
        session.backgrounded = true
        try FileManager.default.removeItem(at: down)
        try await expect(muted)
        XCTAssertEqual(Call.activities.first?.id, id)
        XCTAssertFalse(voice.showsReconnecting)
        session.backgrounded = false
        try Data().write(to: down)
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(session.status, .reconnecting)
        XCTAssertFalse(voice.showsReconnecting)
        XCTAssertFalse(session.showsReconnectWarning)
        XCTAssertEqual(disconnects, 1)
        try FileManager.default.removeItem(at: down)
        let deadline = ContinuousClock.now + .seconds(15)
        while session.status != .connected, ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTAssertEqual(session.status, .connected)
        try await expect(muted)
        voice.toggleMute()
        try await expect(connected)
        voice.toggleDeafen()
        try await expect(muted)
        voice.toggleDeafen()
        await voice.leave()
        try await expect(nil)
        let stage = try XCTUnwrap(session.state?.channels.first { $0.name == "stage" })
        await voice.join(stage.id)
        try await expect(.init(channel: stage.name, reconnecting: false, muted: true))
        await session.signOut()
        try await expect(nil)
    }
}
