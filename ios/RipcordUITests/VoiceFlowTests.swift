import XCTest

/// Voice against the live server's LiveKit, with ripcord-voice-peer ("Tone")
/// in General Voice publishing a 440 Hz tone and a generated screen share.
final class VoiceFlowTests: RipcordUITestCase {
    @MainActor
    private func element(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: identifier).firstMatch
    }

    // CI keeps only the first 300 characters. Never include the view tree or
    // raw errors: the server can supply the text of a voice error.
    @MainActor
    private func joinState() -> String {
        let join = app.buttons["joinVoice"]
        let button = join.exists ? "enabled=\(join.isEnabled) hittable=\(join.isHittable)" : "absent"
        let error = element("voiceError")
        let failure: String
        if !error.exists {
            failure = "none"
        } else if error.label.contains("Couldn't connect to voice") {
            failure = "media"
        } else if error.label.contains("Couldn't reach the server") {
            failure = "network"
        } else {
            failure = "other"
        }
        return "join=\(button) error=\(failure) seat=\(element("voiceMember-RipcordUser").exists) "
            + "peer=\(element("voiceMember-Tone").exists) bar=\(app.buttons["openVoice"].exists) "
            + "listenOnly=\(element("listenOnly").exists)"
    }

    @MainActor
    private func tapJoin(capturePreview: Bool = false) {
        let join = app.buttons["joinVoice"]
        // Join is disabled until the app connection is ready.
        let ready = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "exists == true AND isEnabled == true AND isHittable == true"),
            object: join)
        guard XCTWaiter().wait(for: [ready], timeout: 10) == .completed else {
            XCTFail("Join not ready after 10s: \(joinState())")
            return
        }
        if capturePreview { capture("voice-preview") }
        join.tap()
    }

    @MainActor
    private func waitForValue(_ element: XCUIElement, _ value: String, timeout: TimeInterval = 15)
        async
    {
        await waitUntil(element, NSPredicate(format: "value == %@", value), timeout: timeout)
    }

    /// The watched share's decoded size and frame count, from its
    /// accessibility value, "<w>x<h>, <n> frames".
    @MainActor
    private func decoded(_ video: XCUIElement) -> (width: Int, height: Int, frames: Int)? {
        guard let value = video.value as? String,
            let match = value.firstMatch(of: /(\d+)x(\d+), (\d+) frames/)
        else { return nil }
        return (Int(match.1)!, Int(match.2)!, Int(match.3)!)
    }

    /// Sample twice after the event under test: the previous track's final
    /// frame or a stalled subscription must not count as recovered video.
    @MainActor
    private func assertVideoFlowing() async throws {
        let video = element("screenVideo")
        XCTAssertTrue(video.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertEqual(video.label, "Screen shared by Tone")
        await waitUntil(video, NSPredicate(format: "value CONTAINS ' frames'"), timeout: 20)
        let first = try XCTUnwrap(decoded(video), String(describing: video.value))
        XCTAssertGreaterThan(first.width, 0)
        XCTAssertGreaterThan(first.height, 0)
        try await Task.sleep(for: .seconds(2))
        let later = try XCTUnwrap(decoded(video), String(describing: video.value))
        XCTAssertGreaterThan(later.frames, first.frames, "the share's frames stopped")
    }

    @MainActor
    func testJoinHearWatchMuteDeafenAndLeave() async throws {
        try launchFresh()
        signIn()
        // The list shows who sits in a voice channel before joining.
        XCTAssertTrue(element("voiceSeat-Tone").waitForExistence(timeout: 10), app.debugDescription)

        app.buttons["channel-General Voice"].tap()
        tapJoin(capturePreview: true)

        // In the call with the peer, and hearing it: the speaking value
        // comes from the tone's decoded audio level.
        let tone = element("voiceMember-Tone")
        XCTAssertTrue(tone.waitForExistence(timeout: 20), "No peer after 20s: \(joinState())")
        XCTAssertTrue(
            element("voiceMember-RipcordUser").waitForExistence(timeout: 10), "No seat after 10s: \(joinState())")
        let microphone = app.buttons["toggleMicrophone"]
        XCTAssertTrue(microphone.waitForExistence(timeout: 20), "No mic after 20s: \(joinState())")
        await waitForValue(tone, "Speaking", timeout: 20)
        capture("voice-channel")

        // Watching the share decodes frames that keep coming.
        let watch = app.buttons["watch-Tone"]
        XCTAssertTrue(watch.waitForExistence(timeout: 10), app.debugDescription)
        watch.tap()
        try await assertVideoFlowing()
        capture("screen-share")
        app.buttons["stopWatching"].tap()
        XCTAssertTrue(element("screenVideo").waitForNonExistence(timeout: 10))

        await waitForValue(microphone, "Unmuted")
        microphone.tap()
        await waitForValue(microphone, "Muted")
        microphone.tap()
        await waitForValue(microphone, "Unmuted")

        // Deafening stops what arrives and the microphone; undeafening
        // brings both back.
        let deafen = app.buttons["toggleDeafen"]
        deafen.tap()
        await waitForValue(deafen, "Deafened")
        await waitForValue(microphone, "Muted")
        deafen.tap()
        await waitForValue(deafen, "Listening")
        await waitForValue(microphone, "Unmuted")
        await waitForValue(tone, "Speaking", timeout: 20)

        // The voice bar stays while browsing chat.
        app.navigationBars.buttons.firstMatch.tap()
        openChannel("General Text")
        XCTAssertTrue(app.buttons["toggleMicrophone"].exists, app.debugDescription)
        app.navigationBars.buttons.firstMatch.tap()
        app.buttons["newMessage"].tap()
        XCTAssertTrue(app.buttons["recipient-Ava"].waitForExistence(timeout: 10))
        app.buttons["recipient-Ava"].tap()
        app.buttons["confirmRecipients"].tap()
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["toggleMicrophone"].exists, app.debugDescription)

        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(app.buttons["toggleMicrophone"].waitForNonExistence(timeout: 10))
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(element("voiceSeat-Tone").waitForExistence(timeout: 10))
        XCTAssertTrue(
            element("voiceSeat-RipcordUser").waitForNonExistence(timeout: 10),
            "My seat remained after leaving voice")
    }

    /// Members may join the stage but not speak, so the token has no
    /// microphone and the bar offers none.
    @MainActor
    func testListenOnlyHasNoMicrophoneControl() async throws {
        try launchFresh()
        signIn()
        app.buttons["channel-stage"].tap()
        tapJoin()
        let listenOnly = element("listenOnly")
        XCTAssertTrue(listenOnly.waitForExistence(timeout: 20), "No listen-only control: \(joinState())")
        XCTAssertFalse(app.buttons["toggleMicrophone"].exists)
        XCTAssertTrue(app.buttons["toggleDeafen"].exists)
        // Nothing of ours reaches the room, and the server shows the seat
        // muted.
        try await Task.sleep(for: .seconds(2))
        XCTAssertEqual(listenOnly.value as? String, "Not publishing")
        app.navigationBars.buttons.firstMatch.tap()
        let seat = element("voiceSeat-RipcordUser")
        XCTAssertTrue(seat.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(seat.label.contains("Muted"), seat.label)
        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(listenOnly.waitForNonExistence(timeout: 10))
    }

    /// The proxy cuts both the app WebSocket and LiveKit signalling. Test
    /// a restored seat and a new one after the server's grace expires.
    @MainActor
    func testCallSurvivesAReconnect() async throws {
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"))
        signIn()
        app.buttons["channel-General Voice"].tap()
        tapJoin()
        let tone = element("voiceMember-Tone")
        XCTAssertTrue(
            app.buttons["toggleMicrophone"].waitForExistence(timeout: 20), "No mic after 20s: \(joinState())")
        await waitForValue(tone, "Speaking", timeout: 20)
        let watch = app.buttons["watch-Tone"]
        XCTAssertTrue(watch.waitForExistence(timeout: 10), app.debugDescription)
        watch.tap()
        try await assertVideoFlowing()

        let control = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
        let down = control.appendingPathComponent("proxy-down")
        let peer = try FileHandle(forUpdating: control.appendingPathComponent("voice-peer"))
        let mute = Data("mute screen\n".utf8)
        let unmute = Data("unmute screen\n".utf8)
        addTeardownBlock {
            try? FileManager.default.removeItem(at: down)
            try? peer.write(contentsOf: unmute)
            try? peer.close()
        }

        func bannerState() -> String {
            "voiceMemberCount=\(element("voiceMemberCount").exists) serverMenu=\(app.buttons["serverMenu"].exists) "
                + "voiceChannelRow=\(app.buttons["channel-General Voice"].exists) "
                + "proxyDownFlag=\(FileManager.default.fileExists(atPath: down.path))"
        }

        func resumeCall(_ phase: String) async throws {
            app.navigationBars.buttons.firstMatch.tap()
            let reconnecting = element("reconnecting")
            XCTAssertTrue(
                reconnecting.waitForExistence(timeout: 10),
                "\(phase): no reconnecting banner after 10s: \(bannerState())")
            try FileManager.default.removeItem(at: down)
            XCTAssertTrue(
                reconnecting.waitForNonExistence(timeout: 40),
                "\(phase): reconnecting banner still visible after 40s: \(bannerState())")
            app.buttons["openVoice"].tap()
            await waitForValue(tone, "Speaking", timeout: 30)
        }

        try Data().write(to: down)
        try await Task.sleep(for: .seconds(3))
        try await resumeCall("Short outage")
        let mine = app.descendants(matching: .any).matching(identifier: "voiceMember-RipcordUser")
        XCTAssertTrue(mine.firstMatch.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(mine.count, 1, app.debugDescription)
        try await assertVideoFlowing()
        XCTAssertTrue(app.buttons["toggleMicrophone"].exists, "the call ended after the reconnect")

        // Outlast the server's 60-second seat grace. Our new room sees
        // the peer's share initially muted, as on a desktop restart.
        try Data().write(to: down)
        try await Task.sleep(for: .seconds(67))
        try peer.write(contentsOf: mute)
        try await resumeCall("Past seat grace")
        let video = element("screenVideo")
        await waitForValue(video, "Waiting for video")
        XCTAssertFalse(watch.exists)
        // Keep the replacement muted past the old 15-second watch timeout.
        try await Task.sleep(for: .seconds(20))
        XCTAssertTrue(video.exists, "lost the watch while the publisher was reconnecting")
        try peer.write(contentsOf: unmute)
        try await assertVideoFlowing()

        // Muting a publication already being watched is a normal stop.
        try peer.write(contentsOf: mute)
        XCTAssertTrue(video.waitForNonExistence(timeout: 5))
        try peer.write(contentsOf: unmute)
        XCTAssertTrue(watch.waitForExistence(timeout: 10))
        XCTAssertFalse(video.exists)

        // An explicit stop during the outage wins over recovery.
        watch.tap()
        try await assertVideoFlowing()
        try Data().write(to: down)
        try await Task.sleep(for: .seconds(3))
        app.buttons["stopWatching"].tap()
        try await resumeCall("Explicit stop")
        XCTAssertTrue(watch.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertFalse(video.exists)
        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(app.buttons["toggleMicrophone"].waitForNonExistence(timeout: 10))
    }
}
