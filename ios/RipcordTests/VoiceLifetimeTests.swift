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
        for boundary in [VoiceModel.JoinStep.admitted, .connected] {
            let (session, voice, channel) = try await signedIn()
            defer { voice.beforeResumingJoin = nil; voice.close() }
            var reached: [VoiceModel.JoinStep] = []
            voice.beforeResumingJoin = { step in
                reached.append(step)
                guard step == boundary else { return }
                XCTAssertNil(voice.channelId)
                XCTAssertEqual(voice.joiningChannel, channel)
                await session.signOut()
            }
            await voice.join(channel)
            XCTAssertEqual(reached, boundary == .admitted ? [.admitted] : [.admitted, .connected])
            XCTAssertEqual(session.phase, .signedOut)
            XCTAssertNil(voice.joiningChannel)
            XCTAssertNil(voice.channelId)
            XCTAssertFalse(voice.canSpeak)
            XCTAssertFalse(voice.publishing)
            XCTAssertNil(voice.errorMessage)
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
