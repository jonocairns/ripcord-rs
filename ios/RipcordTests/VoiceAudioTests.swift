import LiveKit
import XCTest

@testable import Ripcord

@MainActor
final class VoiceAudioTests: XCTestCase {
    private struct Stats: Decodable {
        struct Track: Decodable {
            let from: Int64
            let source: String
            let loud: Int
        }
        let received: [Track]
    }

    func testRapidChangesGateAudioAndThePeerHearsOnlyAnOpenMic() async throws {
        let env = ProcessInfo.processInfo.environment
        let log = URL(fileURLWithPath: try XCTUnwrap(env["RIPCORD_E2E_PEER_LOG"]))
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        session.serverURL = try XCTUnwrap(env["RIPCORD_SERVER_URL"])
        session.identity = "ios-audio-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn()
        let voice = try XCTUnwrap(session.voice)
        defer { voice.close() }
        let channel = try XCTUnwrap(session.state?.channels.first { $0.name == "General Voice" })
        await voice.join(channel.id)
        XCTAssertEqual(voice.channelId, channel.id)

        // Tone reports cumulative decoded, non-silent frames every five
        // seconds. Never use the icon or a server echo as proof of silence.
        func samples() throws -> [Int] {
            try String(contentsOf: log, encoding: .utf8).split(separator: "\n").compactMap { line in
                let stats = try? JSONDecoder().decode(Stats.self, from: Data(line.utf8))
                return stats?.received.first { $0.from == voice.myId && $0.source == "Microphone" }?.loud
            }
        }
        func nextSample(above limit: Int = -1) async throws -> Int {
            let count = try samples().count
            let deadline = ContinuousClock.now + .seconds(14)
            while ContinuousClock.now < deadline {
                let all = try samples()
                if all.count > count, let last = all.last, last > limit { return last }
                try await Task.sleep(for: .milliseconds(150))
            }
            throw AudioFailure.missingPeerSample
        }

        let mixer = AudioManager.shared.mixer
        let open = try await nextSample(above: 30)
        voice.toggleMute()
        XCTAssertTrue(voice.micMuted)
        XCTAssertEqual(mixer.micVolume, 0)
        XCTAssertEqual(mixer.outputVolume, 1)
        voice.toggleDeafen()
        XCTAssertEqual(mixer.outputVolume, 0)
        voice.toggleDeafen()
        XCTAssertEqual(mixer.outputVolume, 1)
        XCTAssertEqual(mixer.micVolume, 0, "undeafen lost explicit mute")
        try await Task.sleep(for: .seconds(1))
        let muted = try await nextSample()
        let stillMuted = try await nextSample()
        XCTAssertGreaterThanOrEqual(muted, open)
        XCTAssertEqual(muted, stillMuted)

        voice.toggleMute()
        try await Task.sleep(for: .milliseconds(20))
        voice.toggleDeafen()
        XCTAssertTrue(voice.micMuted)
        XCTAssertEqual(mixer.micVolume, 0)
        XCTAssertEqual(mixer.outputVolume, 0)
        voice.toggleMute()
        XCTAssertFalse(voice.deafened)
        XCTAssertEqual(mixer.micVolume, 1)
        XCTAssertEqual(mixer.outputVolume, 1)
        let reopened = try await nextSample(above: stillMuted + 30)
        let seat = try XCTUnwrap(session.state?.voice.first { $0.userId == voice.myId })
        XCTAssertFalse(seat.state.micMuted || seat.state.soundMuted)
        XCTAssertNil(voice.errorMessage)
        print("Peer loud frames: open=\(open), muted=\(muted)/\(stillMuted), reopened=\(reopened)")
        await session.signOut()
    }

    private enum AudioFailure: Error { case missingPeerSample }
}
