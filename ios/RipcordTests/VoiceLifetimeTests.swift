import LiveKit
import XCTest

@testable import Ripcord

@MainActor
final class VoiceLifetimeTests: XCTestCase {
    private func signedIn(proxy: Bool = false) async throws -> (SessionModel, VoiceModel, Int64) {
        let session = SessionModel(store: KeychainStore(service: UUID().uuidString))
        let key = proxy ? "RIPCORD_PROXY_URL" : "RIPCORD_SERVER_URL"
        session.serverURL = try XCTUnwrap(ProcessInfo.processInfo.environment[key])
        session.identity = "ios-race-\(UUID().uuidString.prefix(8).lowercased())"
        session.password = "\(session.identity)-password"
        await session.signIn(mode: .register)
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
        private func unpublishMic(_ voice: VoiceModel, in channel: Int64) async throws -> (Room, LocalAudioTrack) {
            var connected: Room?
            voice.beforeMicEnable = { connected = $0 }
            await voice.join(channel)
            voice.beforeMicEnable = nil
            let room = try XCTUnwrap(connected)
            let local = room.localParticipant
            let mic = try XCTUnwrap(local.trackPublications.values.first as? LocalTrackPublication)
            let track = try XCTUnwrap(mic.track as? LocalAudioTrack)
            try await local.unpublish(publication: mic)
            XCTAssertTrue(local.trackPublications.isEmpty)
            return (room, track)
        }

        private func waitFor(_ condition: () -> Bool, file: StaticString = #filePath, line: UInt = #line) async throws {
            let deadline = ContinuousClock.now + .seconds(5)
            while !condition(), .now < deadline { try await Task.sleep(for: .milliseconds(50)) }
            XCTAssertTrue(condition(), file: file, line: line)
        }

        // Only deliver the connection changes under test. SessionModel's
        // normal refresh on an unrelated event could rescue a stalled call.
        // By default keep LiveKit off the proxy so cutting Ripcord doesn't cut both.
        private func isolatedCall(proxyMedia: Bool = false) async throws -> (Client, VoiceModel, Int64) {
            let (session, _, channel) = try await signedIn(proxy: true)
            let client = try XCTUnwrap(session.client)
            let url = try XCTUnwrap(ProcessInfo.processInfo.environment[proxyMedia ? "RIPCORD_PROXY_URL" : "RIPCORD_SERVER_URL"])
            let voice = VoiceModel(client: client, serverURL: url, myId: client.state().me.id)
            addTeardownBlock { @MainActor in
                voice.beforeResumingJoin = nil
                voice.beforeMicEnable = nil
                await voice.leave()
                await session.signOut()
            }
            return (client, voice, channel)
        }

        func testMediaLostWhileRestoreOpensMic() async throws {
            let (_, voice, channel) = try await isolatedCall()
            // Leave the mic unpublished so recovery must open it.
            voice.beforeMicEnable = { _ in throw LiveKitError(.insufficientPermissions) }
            await voice.join(channel)
            var lost: Room?
            var replacement: Room?
            voice.beforeMicEnable = { room in
                if lost != nil { replacement = room; return }
                lost = room
                room.removeAllDelegates()
                await room.disconnect()
                voice.roomDisconnected(room, reason: .timedOut)
                throw CancellationError()
            }
            await voice.recover()
            XCTAssertNotNil(lost)
            try await waitFor { replacement?.localParticipant.isMicrophoneEnabled() == true }
            XCTAssertEqual(voice.channelId, channel)
            XCTAssertNil(voice.errorMessage)
        }

        func testReconnectDuringReplacementConnect() async throws {
            try await reconnect(at: .connected)
        }

        func testReconnectAfterReplacementAdmission() async throws {
            try await reconnect(at: .restored)
        }

        func testReconnectAfterInitialAdmission() async throws {
            try await reconnect(at: .admitted)
        }

        private func reconnect(at boundary: VoiceModel.JoinStep) async throws {
            let (client, voice, channel) = try await isolatedCall()
            let control = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"])
            let down = URL(fileURLWithPath: control).appendingPathComponent("proxy-down")
            defer { try? FileManager.default.removeItem(at: down) }
            var room: Room?
            voice.beforeMicEnable = { room = $0 }
            if boundary != .admitted { await voice.join(channel) }
            let original = room
            let generation = client.generation()
            var restored: [UInt64] = []
            var cut = false
            voice.beforeResumingJoin = { step in
                if step == .restored { restored.append(client.generation()) }
                guard step == boundary, !cut else { return }
                cut = true
                try Data().write(to: down)
                try await self.waitFor { client.status() == .reconnecting }
                voice.connectionChanged(client.status(), state: client.state())
                try FileManager.default.removeItem(at: down)
                try await self.waitFor { client.status() == .connected && client.generation() > generation }
                voice.connectionChanged(client.status(), state: client.state())
            }
            if let original {
                await original.disconnect()
            } else {
                await voice.join(channel)
            }
            try await waitFor { cut && room !== original && room?.localParticipant.isMicrophoneEnabled() == true }
            XCTAssertGreaterThan(client.generation(), generation)
            try await waitFor { restored.last == client.generation() }
            XCTAssertEqual(restored, boundary == .admitted ? [client.generation()] : [generation, client.generation()])
            XCTAssertEqual(voice.channelId, channel)
            XCTAssertNil(voice.errorMessage)
        }

        func testPendingTerminalReasonWinsOverRestore() async throws {
            for reason in [LiveKitErrorType.participantRemoved, .duplicateIdentity] {
                let (client, voice, channel) = try await isolatedCall()
                var room: Room?
                voice.beforeMicEnable = { room = $0 }
                await voice.join(channel)
                let original = try XCTUnwrap(room)
                // Hold back the delegate until after recovery, with the room
                // ending either before the request or while it is in flight.
                if reason == .participantRemoved {
                    original.removeAllDelegates()
                    await original.disconnect()
                    voice.beforeResumingJoin = { _ in XCTFail("Restored before learning why the room ended") }
                } else {
                    voice.beforeResumingJoin = { step in
                        guard step == .restored else { return }
                        original.removeAllDelegates()
                        await original.disconnect()
                    }
                }
                await voice.recover()
                XCTAssertEqual(original.connectionState, .disconnected)
                XCTAssertTrue(client.state().voice.contains { $0.userId == voice.myId })
                voice.roomDisconnected(original, reason: reason)
                XCTAssertNil(voice.channelId)
                XCTAssertTrue(room === original)
                XCTAssertEqual(voice.errorMessage, reason == .duplicateIdentity
                    ? "Voice moved to another device." : "You were removed from voice.")
            }
        }

        func testRemovalOverlappingFreshAdmissionReleasesOnlyTheAbandonedSeat() async throws {
            let (observer, _, _) = try await signedIn()
            let peer = try XCTUnwrap(observer.client)
            let control = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"])
            let down = URL(fileURLWithPath: control).appendingPathComponent("proxy-down")
            defer { try? FileManager.default.removeItem(at: down) }
            enum Ending { case pending, removed, snapshot, transferred, rejoined }
            for ending in [Ending.pending, .removed, .snapshot, .transferred, .rejoined] {
                let (client, voice, channel) = try await isolatedCall()
                func listed() -> Bool { peer.state().voice.contains { $0.userId == voice.myId } }
                var room: Room?
                voice.beforeMicEnable = { room = $0 }
                await voice.join(channel)
                let original = try XCTUnwrap(room)
                original.removeAllDelegates()
                try Data().write(to: down)
                try await waitFor { client.status() == .reconnecting }
                try FileManager.default.removeItem(at: down)
                try await waitFor { client.status() == .connected && listed() }
                var fresh = false
                var removal: ClientState?
                voice.beforeResumingJoin = { step in
                    if step == .restoring {
                        // Expire the grace seat via the same server removal
                        // path as the timer without waiting a minute.
                        try await client.voiceLeave()
                        try await self.waitFor {
                            !listed() && original.connectionState == .disconnected
                                && !client.state().voice.contains { $0.userId == voice.myId }
                        }
                        removal = client.state()
                        XCTAssertEqual(original.disconnectError?.type, .participantRemoved)
                    } else if step == .readmitted {
                        fresh = true
                        try await self.waitFor { listed() }
                        voice.beforeResumingJoin = nil
                        if ending == .snapshot {
                            voice.connectionChanged(.connected, state: try XCTUnwrap(removal))
                        } else if ending != .pending {
                            voice.roomDisconnected(original, reason: ending == .transferred ? .duplicateIdentity : .participantRemoved)
                        }
                        if ending == .rejoined { await voice.join(channel) }
                    }
                }
                await voice.recover()
                XCTAssertTrue(fresh)
                if ending == .pending { voice.roomDisconnected(original, reason: .participantRemoved) }
                if ending == .rejoined || ending == .transferred {
                    XCTAssertEqual(voice.channelId, ending == .rejoined ? channel : nil)
                    XCTAssertEqual(voice.errorMessage, ending == .rejoined ? nil : "Voice moved to another device.")
                    _ = try await client.voiceUpdateState(micMuted: nil, soundMuted: nil, trace: nil)
                    XCTAssertTrue(listed())
                } else {
                    XCTAssertNil(voice.channelId)
                    XCTAssertEqual(voice.errorMessage, "You were removed from voice.")
                    try await waitFor { !listed() }
                }
                XCTAssertEqual(client.status(), .connected)
            }
            await observer.signOut()
        }

        func testRemovalDuringRevokedSourceRetryReleasesFreshSeat() async throws {
            let (client, voice, _) = try await isolatedCall(proxyMedia: true)
            let channel = try XCTUnwrap(client.state().channels.first { $0.name == "stage" }).id
            let control = URL(fileURLWithPath: try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"]))
            let flag = control.appendingPathComponent("stage-speaker")
            let down = control.appendingPathComponent("rtc-down")
            defer {
                try? FileManager.default.removeItem(at: down)
                try? FileManager.default.removeItem(at: flag)
            }
            func hasSeat() -> Bool { client.state().voice.contains { $0.userId == voice.myId } }
            func hasVideo() -> Bool {
                client.state().channelPermissions.contains { $0.channelId == channel && $0.permissions.contains(.webcam) }
            }
            try Data("\(voice.myId) video".utf8).write(to: flag, options: .atomic)
            try await waitFor { hasVideo() }
            var room: Room?
            voice.beforeMicEnable = { room = $0 }
            await voice.join(channel)
            // Keep LiveKit from updating the old permissions or accepting
            // the replacement connection until the retry has started.
            try Data().write(to: down)
            try await waitFor { room?.connectionState == .reconnecting }
            XCTAssertTrue(voice.sources.contains(.camera))
            try Data(String(voice.myId).utf8).write(to: flag, options: .atomic)
            try await waitFor { !hasVideo() && hasSeat() }

            var grants: [VoiceModel.JoinStep] = []
            var removal: ClientState?
            voice.beforeResumingJoin = { step in
                if step == .restored {
                    grants.append(step)
                } else if step == .restoring, !grants.isEmpty {
                    try FileManager.default.removeItem(at: down)
                    // Remove the seat after the retry checked it. Deliver the
                    // removal snapshot while the fresh reply is in flight.
                    try await client.voiceLeave()
                    try await self.waitFor { !hasSeat() }
                    removal = client.state()
                } else if step == .readmitted {
                    grants.append(step)
                    try await self.waitFor { hasSeat() }
                    voice.connectionChanged(.connected, state: try XCTUnwrap(removal))
                }
            }
            await voice.recover()
            XCTAssertEqual(grants, [.restored, .readmitted])
            XCTAssertNil(voice.channelId)
            XCTAssertEqual(voice.errorMessage, "You were removed from voice.")
            try await waitFor { !hasSeat() }
            XCTAssertEqual(client.status(), .connected)
        }

        func testReplacementFailureWhileRipcordIsDownWaitsForReconnect() async throws {
            let (session, voice, channel) = try await signedIn(proxy: true)
            let client = try XCTUnwrap(session.client)
            let control = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"])
            let down = URL(fileURLWithPath: control).appendingPathComponent("proxy-down")
            defer {
                try? FileManager.default.removeItem(at: down)
                voice.beforeResumingJoin = nil
                voice.close()
            }
            var room: Room?
            voice.beforeMicEnable = { room = $0 }
            await voice.join(channel)
            let original = try XCTUnwrap(room)
            voice.beforeResumingJoin = { step in
                guard step == .restored else { return }
                voice.beforeResumingJoin = nil
                original.removeAllDelegates()
                await original.disconnect()
                voice.roomDisconnected(original, reason: .timedOut)
                // The replacement now has a token, but cannot reach /rtc.
                try Data().write(to: down)
                try await self.waitFor { client.status() == .reconnecting }
            }
            await voice.recover()
            XCTAssertEqual(client.status(), .reconnecting)
            XCTAssertEqual(voice.channelId, channel)
            XCTAssertNil(voice.errorMessage)
            try FileManager.default.removeItem(at: down)
            try await waitFor { room !== original && room?.localParticipant.isMicrophoneEnabled() == true }
            await session.signOut()
        }

        func testReplacementRetryRespectsChangesWhileRenewingTheSeat() async throws {
            let (observer, _, _) = try await signedIn()
            let peer = try XCTUnwrap(observer.client)
            let control = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"])
            let down = URL(fileURLWithPath: control).appendingPathComponent("rtc-down")
            enum Action { case leave, signOut, rejoin, silence }
            for action in [Action.leave, .signOut, .rejoin, .silence] {
                let (session, voice, channel) = try await signedIn(proxy: true)
                defer {
                    try? FileManager.default.removeItem(at: down)
                    voice.beforeMicEnable = nil
                    voice.beforeResumingJoin = nil
                    voice.close()
                }
                var opened: [Room] = []
                voice.beforeMicEnable = { opened.append($0) }
                await voice.join(channel)
                let original = try XCTUnwrap(opened.first)
                if action == .silence {
                    voice.shareCamera(.front)
                    try await waitFor { voice.camera.preview != nil }
                }
                try Data().write(to: down)
                try await waitFor { original.connectionState == .reconnecting }
                var grants = 0
                voice.beforeResumingJoin = { step in
                    guard step == .restored else { return }
                    grants += 1
                    if grants == 1 {
                        // Force the lost-room path without another full SDK timeout.
                        original.removeAllDelegates()
                        await original.disconnect()
                        voice.roomDisconnected(original, reason: .timedOut)
                        return
                    }
                    // The retry already has a grant with the old mic state.
                    voice.beforeResumingJoin = nil
                    try FileManager.default.removeItem(at: down)
                    switch action {
                    case .leave: await voice.leave()
                    case .signOut: await session.signOut()
                    case .rejoin:
                        await voice.leave()
                        try await Task.sleep(for: .milliseconds(150)) // proxy polls every 50ms
                        await voice.join(channel)
                    case .silence:
                        voice.toggleMute()
                        voice.toggleDeafen()
                    }
                }
                await voice.recover()
                XCTAssertEqual(grants, 2)
                XCTAssertNil(voice.errorMessage)
                XCTAssertEqual(opened.count, action == .rejoin ? 2 : 1)
                if action == .leave || action == .signOut {
                    XCTAssertNil(voice.channelId)
                    XCTAssertFalse(SyntheticAudio.recording.withLock { $0 })
                    try await waitFor { !peer.state().voice.contains { $0.userId == voice.myId } }
                } else {
                    XCTAssertEqual(voice.channelId, channel)
                    try await waitFor { peer.state().voice.contains { $0.userId == voice.myId && $0.channelId == channel } }
                    if action == .silence {
                        try await waitFor {
                            peer.state().voice.contains { $0.userId == voice.myId && $0.state.micMuted && $0.state.soundMuted }
                        }
                        XCTAssertEqual(AudioManager.shared.mixer.outputVolume, 0)
                        XCTAssertFalse(SyntheticAudio.recording.withLock { $0 })
                        XCTAssertTrue(voice.camera.interrupted)
                        XCTAssertNil(voice.camera.preview)
                        voice.toggleDeafen()
                        XCTAssertTrue(voice.micMuted)
                        voice.toggleMute()
                        try await waitFor { opened.last?.localParticipant.isMicrophoneEnabled() == true }
                    }
                    XCTAssertTrue(opened.last?.localParticipant.isMicrophoneEnabled() == true)
                    XCTAssertEqual(opened.last?.localParticipant.trackPublications.count, 1)
                }
                if action != .signOut { await session.signOut() }
            }
            await observer.signOut()
        }

        func testRestoreDoesNotLoopWhileLiveKitReconnects() async throws {
            let (session, voice, channel) = try await signedIn(proxy: true)
            let control = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"])
            let down = URL(fileURLWithPath: control).appendingPathComponent("rtc-down")
            defer {
                try? FileManager.default.removeItem(at: down)
                voice.close()
            }
            var room: Room?
            voice.beforeMicEnable = { room = $0 }
            await voice.join(channel)
            let original = try XCTUnwrap(room)
            try Data().write(to: down)
            try await waitFor { original.connectionState == .reconnecting }
            var restores = 0
            voice.beforeResumingJoin = { if $0 == .restored { restores += 1 } }
            await voice.recover()
            XCTAssertEqual(original.connectionState, .reconnecting)
            try FileManager.default.removeItem(at: down)
            try await waitFor { original.connectionState == .connected }
            XCTAssertEqual(restores, 1)
            XCTAssertEqual(voice.channelId, channel)
            await session.signOut()
        }

        func testRevokedVideoDuringSignallingLossRenewsRoom() async throws {
            try await revokeDuringSignallingLoss(loseSeat: false)
        }

        func testLostSeatStopsMediaWithoutLiveKitRemoval() async throws {
            try await revokeDuringSignallingLoss(loseSeat: true)
        }

        private func revokeDuringSignallingLoss(loseSeat: Bool) async throws {
            let (session, voice, _) = try await signedIn(proxy: true)
            let client = try XCTUnwrap(session.client)
            let channel = try XCTUnwrap(client.state().channels.first { $0.name == "stage" }).id
            let control = URL(fileURLWithPath: try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"]))
            let flag = control.appendingPathComponent("stage-speaker")
            let down = control.appendingPathComponent("rtc-down")
            defer {
                try? FileManager.default.removeItem(at: down)
                try? FileManager.default.removeItem(at: flag)
                voice.beforeMicEnable = nil
                voice.close()
            }
            func hasSeat() -> Bool {
                client.state().voice.contains { $0.userId == voice.myId && $0.channelId == channel }
            }
            func hasVideo() -> Bool {
                client.state().channelPermissions.contains { $0.channelId == channel && $0.permissions.contains(.webcam) }
            }
            try Data("\(voice.myId) video".utf8).write(to: flag, options: .atomic)
            try await waitFor { hasVideo() }
            var connected: Room?
            voice.beforeMicEnable = { connected = $0 }
            await voice.join(channel)
            let original = try XCTUnwrap(connected)
            let generation = client.generation()
            XCTAssertTrue(hasSeat())
            XCTAssertTrue(voice.sources.contains(.camera))
            XCTAssertTrue(original.localParticipant.isMicrophoneEnabled())
            if !loseSeat {
                voice.shareCamera(.front)
                try await waitFor { voice.camera.preview != nil && original.localParticipant.isCameraEnabled() }
            }
            try Data().write(to: down)
            try await waitFor { original.connectionState == .reconnecting }
            let command = loseSeat ? "\(voice.myId) no-join" : String(voice.myId)
            try Data(command.utf8).write(to: flag, options: .atomic)
            try await waitFor { !hasVideo() && hasSeat() == !loseSeat }
            if loseSeat {
                try await waitFor { voice.channelId == nil && !SyntheticAudio.recording.withLock { $0 } }
                XCTAssertEqual(AudioManager.shared.mixer.micVolume, 0)
                XCTAssertEqual(AudioManager.shared.mixer.outputVolume, 0)
                XCTAssertFalse(voice.publishing)
            } else {
                // Keep signalling down through the first renewal. Losing
                // that attempt must not surrender the seat or reopen input.
                try await waitFor { original.connectionState == .disconnected && voice.sources == [.microphone] }
                try await Task.sleep(for: .milliseconds(250))
                XCTAssertEqual(voice.channelId, channel)
                XCTAssertFalse(SyntheticAudio.recording.withLock { $0 })
                try FileManager.default.removeItem(at: down)
                try await waitFor {
                    connected !== original && connected?.connectionState == .connected
                        && connected?.localParticipant.isMicrophoneEnabled() == true
                }
                XCTAssertEqual(voice.channelId, channel)
                XCTAssertEqual(voice.sources, [.microphone])
                XCTAssertEqual(connected?.localParticipant.trackPublications.count, 1)
                XCTAssertTrue(voice.camera.interrupted)
                XCTAssertTrue(SyntheticAudio.recording.withLock { $0 })
                XCTAssertTrue(hasSeat())
            }
            XCTAssertEqual(client.generation(), generation)
            XCTAssertEqual(client.status(), .connected)
            await session.signOut()
            XCTAssertFalse(voice.camera.interrupted)
        }

        func testSpeakRegrantAfterServerUnpublishOpensMicInSameRoom() async throws {
            let (session, voice, _) = try await signedIn()
            let client = try XCTUnwrap(session.client)
            let channel = try XCTUnwrap(client.state().channels.first { $0.name == "stage" }).id
            let control = try XCTUnwrap(ProcessInfo.processInfo.environment["RIPCORD_CONTROL_DIR"])
            let flag = URL(fileURLWithPath: control).appendingPathComponent("stage-speaker")
            let speaker = Data(String(voice.myId).utf8)
            defer {
                try? FileManager.default.removeItem(at: flag)
                voice.close()
            }
            try speaker.write(to: flag, options: .atomic)
            try await waitFor {
                client.state().channelPermissions.contains { $0.channelId == channel && $0.permissions.contains(.speak) }
            }
            // Make TrackUnpublished win the race against the live grant
            // update, keeping the SDK's unmuted track alive across both.
            let (room, oldTrack) = try await unpublishMic(voice, in: channel)
            let local = room.localParticipant
            try FileManager.default.removeItem(at: flag)
            try await waitFor { !voice.canSpeak && !SyntheticAudio.recording.withLock { $0 } }
            try speaker.write(to: flag, options: .atomic)
            try await waitFor { voice.canSpeak && local.isMicrophoneEnabled() }
            XCTAssertFalse(oldTrack.isMuted)
            XCTAssertEqual(room.connectionState, .connected)
            XCTAssertEqual(local.trackPublications.count, 1)
            XCTAssertTrue(SyntheticAudio.recording.withLock { $0 })
            XCTAssertEqual(voice.channelId, channel)
            await session.signOut()
        }

        // Split the SDK's republishAllTracks at the add-track response. It
        // removes the old publication, then starts the same track before it
        // attaches a sender. None of this goes through applyMicrophone.
        private func beginRepublish(_ voice: VoiceModel, in channel: Int64) async throws -> (Room, LocalAudioTrack) {
            let (room, track) = try await unpublishMic(voice, in: channel)
            try await track.start()
            XCTAssertTrue(SyntheticAudio.recording.withLock { $0 })
            return (room, track)
        }

        func testLeaveDuringSDKRepublishStopsUnpublishedCapture() async throws {
            let (session, voice, channel) = try await signedIn()
            let (_, track) = try await beginRepublish(voice, in: channel)
            await voice.leave()
            try await track.stop()
            XCTAssertFalse(SyntheticAudio.recording.withLock { $0 }, "SDK capture survived leave")
            try await track.start()
            XCTAssertFalse(SyntheticAudio.recording.withLock { $0 }, "A late SDK start reopened input")
            try await track.stop()
            await session.signOut()
        }

        func testMuteDuringSDKRepublishClosesCaptureAndMutesTheNewPublication() async throws {
            let (session, voice, channel) = try await signedIn()
            defer { voice.close() }
            let (room, track) = try await beginRepublish(voice, in: channel)
            voice.toggleMute()
            XCTAssertEqual(AudioManager.shared.mixer.micVolume, 0)
            let stopped = ContinuousClock.now + .seconds(2)
            while SyntheticAudio.recording.withLock({ $0 }), .now < stopped {
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTAssertFalse(SyntheticAudio.recording.withLock { $0 }, "Recording while waiting for a sender")
            let mic = try await room.localParticipant.publish(audioTrack: track)
            let deadline = ContinuousClock.now + .seconds(2)
            while !mic.isMuted, .now < deadline { try await Task.sleep(for: .milliseconds(20)) }
            XCTAssertTrue(mic.isMuted, "SDK republished an open mic")
            XCTAssertFalse(SyntheticAudio.recording.withLock { $0 })
            voice.toggleMute()
            let opened = ContinuousClock.now + .seconds(3)
            while (mic.isMuted || !SyntheticAudio.recording.withLock({ $0 })), .now < opened {
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTAssertFalse(mic.isMuted)
            XCTAssertTrue(SyntheticAudio.recording.withLock { $0 })
            await session.signOut()
        }

        func testRestoreDuringSDKRepublishCannotCreateASecondMicrophone() async throws {
            let (session, voice, channel) = try await signedIn()
            defer { voice.close() }
            let (room, track) = try await beginRepublish(voice, in: channel)
            await voice.recover()
            XCTAssertTrue(room.localParticipant.trackPublications.isEmpty, "Restore raced the SDK sender")
            _ = try await room.localParticipant.publish(audioTrack: track)
            XCTAssertEqual(room.localParticipant.trackPublications.count, 1)
            XCTAssertTrue(room.localParticipant.isMicrophoneEnabled())
            XCTAssertNil(voice.errorMessage)
            await session.signOut()
        }

        func testSDKOnlyRepublishFailureRecoversWithoutASeatUpdate() async throws {
            let (session, voice, channel) = try await signedIn()
            defer { voice.beforeMicEnable = nil; voice.close() }
            let (room, track) = try await beginRepublish(voice, in: channel)
            var replacement: Room?
            voice.beforeMicEnable = { replacement = $0 }
            XCTAssertTrue(room.localParticipant.trackPublications.isEmpty)
            try await track.stop()
            let deadline = ContinuousClock.now + .seconds(22)
            while replacement?.localParticipant.isMicrophoneEnabled() != true, .now < deadline {
                try await Task.sleep(for: .milliseconds(100))
            }
            XCTAssertFalse(track.isMuted)
            XCTAssertEqual(room.connectionState, .disconnected)
            XCTAssertEqual(replacement?.localParticipant.trackPublications.count, 1)
            XCTAssertTrue(replacement?.localParticipant.isMicrophoneEnabled() == true)
            XCTAssertTrue(SyntheticAudio.recording.withLock { $0 })
            XCTAssertEqual(voice.channelId, channel)
            await session.signOut()
        }

        func testFullReconnectRestoresMicButRequiresExplicitCameraRestart() async throws {
            let (session, voice, channel) = try await signedIn()
            defer { voice.close() }
            var connected: Room?
            voice.beforeMicEnable = { connected = $0 }
            await voice.join(channel)
            voice.beforeMicEnable = nil
            let room = try XCTUnwrap(connected)
            let local = room.localParticipant
            let oldMic = try XCTUnwrap(local.localAudioTracks.first)
            voice.shareCamera(.front)
            try await waitFor { voice.camera.preview != nil && local.isCameraEnabled() }
            let oldCamera = try XCTUnwrap(voice.camera.preview)

            try await room.debug_simulate(scenario: .fullReconnect)
            let deadline = ContinuousClock.now + .seconds(10)
            while (!local.isMicrophoneEnabled() || local.localAudioTracks.first === oldMic), .now < deadline {
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTAssertTrue(local.localAudioTracks.first !== oldMic)
            XCTAssertEqual(local.trackPublications.count, 1)
            XCTAssertTrue(local.isMicrophoneEnabled())
            XCTAssertTrue(SyntheticAudio.recording.withLock { $0 })
            XCTAssertTrue(oldCamera.isMuted)
            XCTAssertFalse(local.isCameraEnabled())
            XCTAssertNil(voice.camera.preview)
            XCTAssertTrue(voice.camera.interrupted)

            voice.shareCamera(.back)
            try await waitFor { voice.camera.preview != nil && local.isCameraEnabled() }
            XCTAssertEqual(local.localVideoTracks.count, 1)
            XCTAssertTrue(local.isMicrophoneEnabled())
            XCTAssertFalse(voice.camera.interrupted)
            await session.signOut()
        }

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
        for boundary in [VoiceModel.JoinStep.admitted, .connected, .restored] {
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
            if boundary == .restored { await voice.recover() }
            XCTAssertNil(voice.beforeResumingJoin)
            XCTAssertEqual(voice.channelId, channel)
            XCTAssertNil(voice.errorMessage)
            XCTAssertTrue(session.client?.state().voice.contains { $0.userId == voice.myId } == true)
            await session.signOut()
        }
    }
}
