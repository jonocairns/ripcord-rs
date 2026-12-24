import LiveKit
import XCTest

@testable import Ripcord

@MainActor
final class VoiceLifetimeTests: XCTestCase {
    private func signedIn() async throws -> (SessionModel, VoiceModel, Int64) {
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        session.serverURL = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_SERVER_URL"])
        session.identity = "ios-race-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn()
        let voice = try XCTUnwrap(session.voice)
        let channel = try XCTUnwrap(session.state?.channels.first { $0.name == "General Voice" })
        return (session, voice, channel.id)
    }

    // Delay delivery of each real success, not the start of its request.
    func testSignOutDuringAdmissionAndRoomConnect() async throws {
        let (observer, _, _) = try await signedIn()
        for boundary in [VoiceModel.JoinStep.admitted, .connected] {
            let (session, voice, channel) = try await signedIn()
            defer { voice.beforeResumingJoin = nil; voice.close() }
            func checkSeat(present: Bool) async throws {
                let client = try XCTUnwrap(observer.client)
                let deadline = ContinuousClock.now + .seconds(3)
                while ContinuousClock.now < deadline {
                    if client.state().voice.contains(where: { $0.userId == voice.myId }) == present { return }
                    try await Task.sleep(for: .milliseconds(50))
                }
                XCTFail("Other client did not see seat present=\(present)")
            }
            var reached: [VoiceModel.JoinStep] = []
            voice.beforeResumingJoin = { step in
                reached.append(step)
                guard step == boundary else { return }
                XCTAssertNil(voice.channelId)
                XCTAssertEqual(voice.joiningChannel, channel)
                try await checkSeat(present: true)
                await session.signOut()
            }
            await voice.join(channel)
            try await checkSeat(present: false)
            XCTAssertEqual(reached, boundary == .admitted ? [.admitted] : [.admitted, .connected])
            XCTAssertEqual(session.phase, .signedOut)
            XCTAssertNil(voice.joiningChannel)
            XCTAssertNil(voice.channelId)
            XCTAssertFalse(voice.canSpeak)
            XCTAssertFalse(voice.publishing)
            XCTAssertNil(voice.errorMessage)
        }
        await observer.signOut()
    }

    #if targetEnvironment(simulator)
        func testSignOutAfterCaptureBeforePublication() async throws {
            let (session, voice, channel) = try await signedIn()
            defer { voice.beforeMicEnable = nil; voice.close() }
            voice.beforeMicEnable = { room in
                // Match LiveKit's early capture and rollback before a sender exists.
                let track = await LocalAudioTrack.createTrack(options: .noProcessing)
                try await track.start()
                XCTAssertTrue(SyntheticAudio.recording.withLock { $0 })
                await session.signOut()
                await room.disconnect()
                try await track.stop()
                throw CancellationError()
            }
            await voice.join(channel)
            XCTAssertEqual(session.phase, .signedOut)
            XCTAssertFalse(SyntheticAudio.recording.withLock { $0 }, "Recording survived failed publish and disconnect")
            XCTAssertNil(voice.errorMessage)
        }

        func testLateCaptureFailureDoesNotStopAPendingReplacement() async throws {
            let (session, voice, channel) = try await signedIn()
            let (nextSession, next, _) = try await signedIn()
            defer { voice.beforeMicEnable = nil; next.beforeMicEnable = nil; voice.close(); next.close() }
            var ready = false
            var resume = false
            voice.beforeMicEnable = { room in
                await session.signOut()
                await room.disconnect()
                ready = true
                let deadline = ContinuousClock.now + .seconds(10)
                while !resume, .now < deadline { try await Task.sleep(for: .milliseconds(10)) }
                XCTAssertTrue(resume)
                throw CancellationError()
            }
            let first = Task { await voice.join(channel) }
            let deadline = ContinuousClock.now + .seconds(10)
            while !ready, .now < deadline { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertTrue(ready)
            next.beforeMicEnable = { room in
                let track = await LocalAudioTrack.createTrack(options: .noProcessing)
                try await track.start()
                XCTAssertFalse(room.localParticipant.isMicrophoneEnabled())
                resume = true
                await first.value
                XCTAssertTrue(SyntheticAudio.recording.withLock { $0 }, "Old failure stopped new capture")
                try await track.stop()
            }
            await next.join(channel)
            XCTAssertTrue(resume)
            XCTAssertNil(next.errorMessage)
            XCTAssertTrue(SyntheticAudio.recording.withLock { $0 })
            await nextSession.signOut()
        }
    #endif

    func testGrantDuringFailedPublishRechecksTheMic() async throws {
        let (session, voice, channel) = try await signedIn()
        defer { voice.beforeMicEnable = nil; voice.close() }
        var pending: Room?
        voice.beforeMicEnable = { room in
            pending = room
            voice.beforeMicEnable = nil
            await voice.permissionsChanged(room.localParticipant.permissions, in: room)
            throw LiveKitError(.insufficientPermissions)
        }
        await voice.join(channel)
        let room = try XCTUnwrap(pending)
        XCTAssertTrue(room.localParticipant.isMicrophoneEnabled())
        XCTAssertNil(voice.errorMessage)
        await session.signOut()
    }

    func testMatchingLiveGrantRepairsMissingPublicationOnlyWithOpenMic() async throws {
        for mute in [false, true] {
            let (session, voice, channel) = try await signedIn()
            defer { voice.beforeMicEnable = nil; voice.close() }
            var pending: Room?
            voice.beforeMicEnable = { room in
                // The seat already allows capture but the SDK hasn't applied it.
                pending = room
                throw LiveKitError(.insufficientPermissions)
            }
            await voice.join(channel)
            let room = try XCTUnwrap(pending)
            let local = room.localParticipant
            let grant = local.permissions
            XCTAssertEqual(voice.sources, VoiceRules.sources(
                canPublish: grant.canPublish, publishable: grant.canPublishSources))
            XCTAssertFalse(local.isMicrophoneEnabled())
            voice.beforeMicEnable = nil
            if mute { voice.toggleMute() }
            await voice.permissionsChanged(grant, in: room)
            XCTAssertEqual(local.isMicrophoneEnabled(), !mute)
            if !mute { XCTAssertNil(voice.errorMessage) }
            await session.signOut()
        }
    }

    func testLateFailureCannotLeaveAReplacementInTheSameChannel() async throws {
        for boundary in [VoiceModel.JoinStep.admitted, .connected] {
            let (session, voice, channel) = try await signedIn()
            defer { voice.beforeResumingJoin = nil; voice.close() }
            voice.beforeResumingJoin = { step in
                guard step == boundary else { return }
                voice.beforeResumingJoin = nil
                await voice.leave()
                await voice.join(channel)
                throw CancellationError()
            }
            await voice.join(channel)
            XCTAssertNil(voice.beforeResumingJoin)
            XCTAssertEqual(voice.channelId, channel)
            XCTAssertNil(voice.errorMessage)
            XCTAssertTrue(session.client?.state().voice.contains { $0.userId == voice.myId } == true)
            await session.signOut()
        }
    }
}
