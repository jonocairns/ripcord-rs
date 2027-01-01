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
            let live: Bool
        }
        let received: [Track]
    }

    private func signedIn(proxy: Bool = false) async throws -> SessionModel {
        let env = ProcessInfo.processInfo.environment
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        session.serverURL = try XCTUnwrap(env[proxy ? "RIPCORD_PROXY_URL" : "RIPCORD_SERVER_URL"])
        session.identity = "ios-audio-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn(mode: .register)
        addTeardownBlock { @MainActor in await session.signOut() }
        return session
    }

    // Tone reports cumulative decoded, non-silent frames every five seconds.
    // The count can start over on a new subscription.
    private func nextSample(from voice: VoiceModel, above limit: Int = -1) async throws -> Int {
        let path = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_E2E_PEER_LOG"])
        let file = try FileHandle(forReadingFrom: URL(fileURLWithPath: path))
        defer { try? file.close() }
        try file.seekToEnd()
        let deadline = ContinuousClock.now + .seconds(14)
        var pending = Data()
        while .now < deadline {
            if let chunk = try file.readToEnd() { pending.append(chunk) }
            while let newline = pending.firstIndex(of: 10) {
                let line = pending[..<newline]
                pending.removeSubrange(...newline)
                guard let stats = try? JSONDecoder().decode(Stats.self, from: line),
                    let mic = stats.received.first(where: { $0.from == voice.myId && $0.source == "Microphone" }),
                    mic.live, mic.loud > limit else { continue }
                return mic.loud
            }
            try await Task.sleep(for: .milliseconds(150))
        }
        throw AudioFailure.missingPeerSample
    }

    func testRapidChangesGateAudioAndThePeerHearsOnlyAnOpenMic() async throws {
        let session = try await signedIn()
        let voice = try XCTUnwrap(session.voice)
        let channel = try XCTUnwrap(session.state?.channels.first { $0.name == "General Voice" })
        #if DEBUG
            voice.beforeMicEnable = { _ in XCTFail("A muted join must never open the mic") }
        #endif
        await voice.join(channel.id, muted: true)
        XCTAssertEqual(voice.channelId, channel.id)

        let mixer = AudioManager.shared.mixer
        XCTAssertEqual(mixer.micVolume, 0)
        XCTAssertFalse(voice.publishing)
        let joined = try XCTUnwrap(session.client?.state().voice.first { $0.userId == voice.myId })
        XCTAssertTrue(joined.state.micMuted)
        #if DEBUG
            voice.beforeMicEnable = nil
        #endif
        voice.toggleMute()
        let open = try await nextSample(from: voice, above: 30)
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
        let muted = try await nextSample(from: voice)
        let stillMuted = try await nextSample(from: voice)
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
        let reopened = try await nextSample(from: voice, above: stillMuted + 30)
        let seat = try XCTUnwrap(session.state?.voice.first { $0.userId == voice.myId })
        XCTAssertFalse(seat.state.micMuted || seat.state.soundMuted)
        XCTAssertNil(voice.errorMessage)
        voice.toggleDeafen()
        await voice.leave()
        await voice.join(channel.id, muted: true)
        XCTAssertEqual(voice.channelId, channel.id)
        XCTAssertTrue(voice.micMuted)
        XCTAssertFalse(voice.deafened)
        XCTAssertEqual(mixer.outputVolume, 1)
        print("Peer loud frames: open=\(open), muted=\(muted)/\(stillMuted), reopened=\(reopened)")
    }

    #if targetEnvironment(simulator)
        func testReplacementWhenBothReturnTogether() async throws {
            try await replaceAfterExpiry(chatFirst: false)
        }

        func testReplacementWhenChatReturnsFirst() async throws {
            try await replaceAfterExpiry(chatFirst: true)
        }

        private func replaceAfterExpiry(chatFirst: Bool) async throws {
            let observer = try await signedIn()
            let peer = try XCTUnwrap(observer.client)
            let session = try await signedIn(proxy: true)
            let client = try XCTUnwrap(session.client)
            let voice = try XCTUnwrap(session.voice)
            let channel = try XCTUnwrap(session.state?.channels.first { $0.name == "General Voice" }).id
            let text = try XCTUnwrap(session.state?.channels.first { $0.name == "General Text" }).id
            let control = URL(fileURLWithPath: try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"]))
            let down = control.appendingPathComponent("proxy-down")
            let rtc = control.appendingPathComponent("rtc-down")
            defer {
                try? FileManager.default.removeItem(at: down)
                try? FileManager.default.removeItem(at: rtc)
                voice.beforeMicEnable = nil
                voice.beforeResumingJoin = nil
            }
            func seats() -> Int { peer.state().voice.filter { $0.userId == voice.myId && $0.channelId == channel }.count }
            func wait(_ phase: String, _ seconds: Int, until ready: () -> Bool) async throws {
                let deadline = ContinuousClock.now + .seconds(seconds)
                while !ready(), .now < deadline { try await Task.sleep(for: .milliseconds(100)) }
                guard ready() else { throw AudioFailure.timeout(phase, voice.errorMessage) }
            }
            var room: Room?
            voice.beforeMicEnable = { room = $0 }
            await voice.join(channel)
            let original = try XCTUnwrap(room)
            try await wait("screen", 15) { voice.videos.contains { $0.feed == .screen } }
            let screen = try XCTUnwrap(voice.videos.first { $0.feed == .screen })
            voice.watch(screen)
            voice.toggleSpeaker()
            try await wait("initial media", 15) {
                seats() == 1 && voice.watchedVideo.frames > 5 && voice.speaking.contains(screen.userId)
            }
            let open = try await nextSample(from: voice, above: 30)
            let generation = client.generation()
            var readmitted = false
            voice.beforeResumingJoin = { if $0 == .readmitted { readmitted = true } }
            let start = ContinuousClock.now
            try Data().write(to: down)
            if chatFirst { try Data().write(to: rtc) }
            // Outlast both LiveKit's reconnect and the server's 60s grace.
            // The direct observer can see expiry while the app is offline.
            try await wait("seat expiry", 80) { seats() == 0 && original.connectionState == .disconnected }
            try FileManager.default.removeItem(at: down)
            try await wait("chat and fresh admission", 40) {
                session.status == .connected && client.generation() > generation && readmitted
            }
            let sent = try await client.sendMessage(channelId: text, content: "Chat restored", files: [])
            let page = try await peer.listMessages(channelId: text, before: nil, limit: 10)
            XCTAssertTrue(page.messages.contains { $0.id == sent.id })
            print("Chat verified after \(start.duration(to: .now)), RTC blocked=\(chatFirst)")
            if chatFirst {
                try await Task.sleep(for: .seconds(8))
                XCTAssertTrue(voice.showsReconnecting)
                XCTAssertFalse(session.showsReconnectWarning)
                XCTAssertEqual(seats(), 1)
                XCTAssertFalse(SyntheticAudio.recording.withLock { $0 })
                try FileManager.default.removeItem(at: rtc)
            }
            let healed = ContinuousClock.now
            guard voice.channelId == channel else { return XCTFail(voice.errorMessage ?? "Call lost") }
            try await wait("replacement media", 30) {
                room !== original && room?.connectionState == .connected && !voice.showsReconnecting
                    && voice.watchedVideo.frames > 5 && voice.speaking.contains(screen.userId)
            }
            let elapsed = healed.duration(to: .now)
            // Require ongoing playback between peer samples, not just the
            // burst of frames and audio that first signalled recovery.
            let first = try await nextSample(from: voice, above: 30)
            let frames = voice.watchedVideo.frames
            XCTAssertTrue(voice.speaking.contains(screen.userId))
            let later = try await nextSample(from: voice, above: first + 30)
            XCTAssertTrue(voice.speaking.contains(screen.userId))
            XCTAssertEqual(voice.watching, screen)
            XCTAssertGreaterThan(voice.watchedVideo.frames, frames + 30)
            XCTAssertEqual(voice.speakerOn, false)
            XCTAssertEqual(voice.channelId, channel)
            XCTAssertEqual(seats(), 1)
            XCTAssertNil(voice.errorMessage)
            print("Replacement media in \(elapsed), loud before=\(open), after=\(first)→\(later), video=\(frames)→\(voice.watchedVideo.frames)")
        }
    #endif

    private enum AudioFailure: Error { case missingPeerSample, timeout(String, String?) }
}
