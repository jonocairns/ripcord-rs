import AVFoundation
import LiveKit
import XCTest

@testable import Ripcord

@MainActor
final class VoiceCueTests: XCTestCase {
    private func signedIn() async throws -> (VoiceModel, Int64) {
        let environment = ProcessInfo.processInfo.environment
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        session.serverURL = try XCTUnwrap(environment["RIPCORD_SERVER_URL"])
        session.identity = "ios-cue-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn(mode: .register)
        addTeardownBlock { @MainActor in await session.signOut() }
        let voice = try XCTUnwrap(session.voice, session.errorMessage ?? "sign-in failed")
        let channel = try XCTUnwrap(session.state?.channels.first { $0.name == "General Voice" })
        return (voice, channel.id)
    }

    func testEffectsOffKeepsVoiceControlsWorking() async throws {
        let (voice, channel) = try await signedIn()
        let defaults = UserDefaults.standard
        defaults.set(false, forKey: InteractionSounds.enabledKey)
        defer {
            defaults.removeObject(forKey: InteractionSounds.enabledKey)
            InteractionSounds.onPlay = nil
        }
        var played: [Sound] = []
        InteractionSounds.onPlay = { played.append($0) }
        InteractionSounds.play(.message)
        await voice.join(channel)
        XCTAssertEqual(voice.channelId, channel)
        voice.toggleMute()
        XCTAssertEqual(AudioManager.shared.mixer.micVolume, 0)
        voice.toggleDeafen()
        XCTAssertEqual(AudioManager.shared.mixer.outputVolume, 0)
        voice.toggleMute()
        XCTAssertEqual(AudioManager.shared.mixer.micVolume, 1)
        XCTAssertEqual(AudioManager.shared.mixer.outputVolume, 1)
        await voice.leave()
        XCTAssertTrue(played.isEmpty)
        defaults.set(true, forKey: InteractionSounds.enabledKey)
        InteractionSounds.play(.message)
        XCTAssertTrue(InteractionSounds.isPlaying(.message))
        XCTAssertEqual(played, [.message])
    }

    func testQueuedCuesRespectSilentModeOnlyOutsideLiveKit() async throws {
        let (voice, channel) = try await signedIn()
        let session = AVAudioSession.sharedInstance()
        var call: SessionRequirementHandle?
        defer {
            voice.beforeResumingJoin = nil
            try? call?.release()
        }
        voice.beforeResumingJoin = { step in
            if step == .admitted {
                InteractionSounds.play(.message)
                XCTAssertTrue(InteractionSounds.isPlaying(.message))
                XCTAssertEqual(session.category, .ambient)
                InteractionSounds.play(.message)
            } else if step == .connected {
                // Manual rendering has no device session. Model LiveKit taking
                // ownership before the app has finished joining.
                call = try AudioManager.shared.acquireSessionRequirement(.playbackAndRecording)
                InteractionSounds.play(.message)
                XCTAssertTrue(InteractionSounds.isPlaying(.message))
                XCTAssertEqual(session.category, .playAndRecord)
            }
        }
        await voice.join(channel)
        XCTAssertEqual(voice.channelId, channel)
        // Leave while a cue still holds its own call session requirement.
        voice.toggleMute()
        XCTAssertEqual(AudioManager.shared.mixer.micVolume, 0)
        XCTAssertTrue(InteractionSounds.isPlaying(.mute))
        try call?.release()
        await voice.leave()
        XCTAssertTrue(InteractionSounds.isPlaying(.leave))
        XCTAssertEqual(session.category, .ambient)
        InteractionSounds.play(.message)
        await voice.join(channel)
        XCTAssertEqual(voice.channelId, channel)
        XCTAssertEqual(session.category, .playAndRecord)
    }

    func testMicRestartKeepsTheCallCategoryDuringEachCue() async throws {
        let (voice, channel) = try await signedIn()
        var finished: Set<Sound> = []
        InteractionSounds.onFinish = { sound, success in
            XCTAssertTrue(success, "Playback failed: \(sound)")
            finished.insert(sound)
        }
        defer { InteractionSounds.onFinish = nil }
        func waitForFinish(_ sound: Sound) async throws {
            let deadline = ContinuousClock.now + .seconds(5)
            while !finished.contains(sound), .now < deadline { try await Task.sleep(for: .milliseconds(20)) }
            XCTAssertNotNil(finished.remove(sound), "Missing completion for \(sound)")
        }

        await voice.join(channel)
        XCTAssertEqual(voice.channelId, channel, voice.errorMessage ?? "join failed")
        try await waitForFinish(.join)
        let audio = AudioManager.shared
        try XCTSkipUnless(audio.isManualRenderingMode)
        // Manual rendering bypasses LiveKit's device session observer. Deliver
        // a full stop/start to it while the actual cue is playing. A separate
        // playback request makes a category downgrade observable after release.
        let engine = AVAudioEngine()
        let playback = try audio.acquireSessionRequirement(.playbackOnly)
        let observer = audio.audioSession
        defer {
            _ = observer.engineDidDisable(engine, isPlayoutEnabled: false, isRecordingEnabled: false)
            try? playback.release()
        }
        XCTAssertEqual(observer.engineWillEnable(engine, isPlayoutEnabled: true, isRecordingEnabled: true), 0)
        let session = AVAudioSession.sharedInstance()
        for sound in [Sound.mute, .unmute, .deafen, .undeafen] {
            if sound == .mute || sound == .unmute { voice.toggleMute() } else { voice.toggleDeafen() }
            let muted = sound == .mute || sound == .deafen
            XCTAssertEqual(audio.mixer.micVolume, muted ? 0 : 1)
            let deadline = ContinuousClock.now + .seconds(3)
            while audio.isMicrophoneMuted != muted, .now < deadline { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(audio.isMicrophoneMuted, muted)
            XCTAssertTrue(InteractionSounds.isPlaying(sound))
            XCTAssertEqual(session.category, .playAndRecord, "before restart during \(sound)")
            if muted {
                XCTAssertEqual(observer.engineDidDisable(engine, isPlayoutEnabled: false, isRecordingEnabled: false), 0)
            } else {
                XCTAssertEqual(observer.engineWillEnable(engine, isPlayoutEnabled: true, isRecordingEnabled: true), 0)
            }
            XCTAssertEqual(session.category, .playAndRecord, "after restart during \(sound)")
            try await waitForFinish(sound)
            XCTAssertEqual(session.category, muted ? .playback : .playAndRecord)
            if sound == .mute {
                // Deafening an already muted listener must not change routes.
                for cue in [Sound.deafen, .undeafen] {
                    voice.toggleDeafen()
                    XCTAssertTrue(InteractionSounds.isPlaying(cue))
                    XCTAssertEqual(session.category, .playback)
                    try await waitForFinish(cue)
                }
            }
        }
    }

    /// The Join cue answers the tap while the call is still connecting, and
    /// connecting adds no second one.
    func testJoinCuePlaysBeforeTheCallConnects() async throws {
        let (voice, channel) = try await signedIn()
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
        }

        await voice.join(channel)
        XCTAssertEqual(voice.channelId, channel, voice.errorMessage ?? "join failed")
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
        XCTAssertEqual(cues.first?.joining, channel)
        XCTAssertNil(cues.first?.channel, "the Join cue waited for the call to connect")
        let deadline = ContinuousClock.now + .seconds(6)
        while finished.values.reduce(0, +) < 10, .now < deadline {
            try await Task.sleep(for: .milliseconds(50))
        }
        XCTAssertEqual(finished, [.join: 1, .leave: 1, .mute: 2, .unmute: 2, .deafen: 2, .undeafen: 2])
    }
}
