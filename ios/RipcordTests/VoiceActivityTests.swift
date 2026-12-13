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
        await session.signIn()
        let voice = try XCTUnwrap(session.voice, session.errorMessage ?? "sign-in failed")
        defer {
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
        try Data().write(to: down)
        try await expect(.init(channel: channel.name, reconnecting: true, muted: true))
        try FileManager.default.removeItem(at: down)
        try await expect(muted)
        XCTAssertEqual(Call.activities.first?.id, id)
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
