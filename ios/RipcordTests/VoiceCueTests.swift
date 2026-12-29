import XCTest

@testable import Ripcord

final class VoiceCueTests: XCTestCase {
    /// The Join cue answers the tap while the call is still connecting, and
    /// connecting adds no second one.
    @MainActor
    func testJoinCuePlaysBeforeTheCallConnects() async throws {
        let environment = ProcessInfo.processInfo.environment
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        session.serverURL = try XCTUnwrap(environment["RIPCORD_SERVER_URL"])
        session.identity = "ios-cue-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn(mode: .register)
        let voice = try XCTUnwrap(session.voice, session.errorMessage ?? "sign-in failed")
        var cues: [(sound: Sound, joining: Int64?, channel: Int64?)] = []
        var finished: [Sound: Int] = [:]
        InteractionSounds.onFinish = { sound, success in
            XCTAssertTrue(success, "Playback failed: \(sound)")
            finished[sound, default: 0] += 1
        }
        InteractionSounds.onPlay = { sound in
            guard sound == .join || sound == .leave else { return }
            cues.append((sound, voice.joiningChannel, voice.channelId))
        }
        defer {
            InteractionSounds.onPlay = nil
            InteractionSounds.onFinish = nil
            voice.close()
        }

        let channel = try XCTUnwrap(session.state?.channels.first { $0.name == "General Voice" })
        await voice.join(channel.id)
        XCTAssertEqual(voice.channelId, channel.id, voice.errorMessage ?? "join failed")
        // Repeating a sound before the first clip ends must not rewind it.
        for _ in 0..<2 {
            voice.toggleMute()
            voice.toggleMute()
            voice.toggleDeafen()
            voice.toggleDeafen()
            try await Task.sleep(for: .milliseconds(80))
        }
        await voice.leave()
        XCTAssertEqual(cues.map(\.sound), [.join, .leave])
        XCTAssertEqual(cues.first?.joining, channel.id)
        XCTAssertNil(cues.first?.channel, "the Join cue waited for the call to connect")
        let deadline = ContinuousClock.now + .seconds(6)
        while finished.values.reduce(0, +) < 10, .now < deadline {
            try await Task.sleep(for: .milliseconds(50))
        }
        XCTAssertEqual(finished, [.join: 1, .leave: 1, .mute: 2, .unmute: 2, .deafen: 2, .undeafen: 2])
    }
}
