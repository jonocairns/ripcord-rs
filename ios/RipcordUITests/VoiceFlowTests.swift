import XCTest

/// Voice against the live server's LiveKit, with ripcord-voice-peer ("Tone")
/// in General Voice publishing a 440 Hz tone and a generated screen share.
final class VoiceFlowTests: RipcordUITestCase {
    @MainActor
    private func element(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: identifier).firstMatch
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

    @MainActor
    func testJoinHearWatchMuteDeafenAndLeave() async throws {
        try launchFresh()
        signIn()
        // The list shows who sits in a voice channel before joining.
        XCTAssertTrue(element("voiceSeat-Tone").waitForExistence(timeout: 10), app.debugDescription)

        app.buttons["channel-General Voice"].tap()
        let join = app.buttons["joinVoice"]
        XCTAssertTrue(join.waitForExistence(timeout: 10), app.debugDescription)
        capture("voice-preview")
        join.tap()

        // In the call with the peer, and hearing it: the speaking value
        // comes from the tone's decoded audio level.
        let tone = element("voiceMember-Tone")
        XCTAssertTrue(tone.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertTrue(element("voiceMember-RipcordUser").waitForExistence(timeout: 10))
        let microphone = app.buttons["toggleMicrophone"]
        XCTAssertTrue(microphone.waitForExistence(timeout: 20), app.debugDescription)
        await waitForValue(tone, "Speaking", timeout: 20)
        capture("voice-channel")

        // Watching the share decodes frames that keep coming.
        let watch = app.buttons["watch-Tone"]
        XCTAssertTrue(watch.waitForExistence(timeout: 10), app.debugDescription)
        watch.tap()
        let video = element("screenVideo")
        XCTAssertTrue(video.waitForExistence(timeout: 10), app.debugDescription)
        await waitUntil(video, NSPredicate(format: "value CONTAINS ' frames'"), timeout: 20)
        let first = try XCTUnwrap(decoded(video), String(describing: video.value))
        XCTAssertGreaterThan(first.width, 0)
        XCTAssertGreaterThan(first.height, 0)
        try await Task.sleep(for: .seconds(2))
        let later = try XCTUnwrap(decoded(video), String(describing: video.value))
        XCTAssertGreaterThan(later.frames, first.frames, "the share's frames stopped")
        capture("screen-share")
        app.buttons["stopWatching"].tap()
        XCTAssertTrue(video.waitForNonExistence(timeout: 10))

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

        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(app.buttons["toggleMicrophone"].waitForNonExistence(timeout: 10))
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(element("voiceSeat-Tone").waitForExistence(timeout: 10))
        XCTAssertFalse(element("voiceSeat-RipcordUser").exists, app.debugDescription)
    }

    /// Members may join the stage but not speak, so the token has no
    /// microphone and the bar offers none.
    @MainActor
    func testListenOnlyHasNoMicrophoneControl() async throws {
        try launchFresh()
        signIn()
        app.buttons["channel-stage"].tap()
        let join = app.buttons["joinVoice"]
        XCTAssertTrue(join.waitForExistence(timeout: 10), app.debugDescription)
        join.tap()
        let listenOnly = element("listenOnly")
        XCTAssertTrue(listenOnly.waitForExistence(timeout: 20), app.debugDescription)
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

    /// The fixture's proxy cuts the app's connection to the server, both
    /// the WebSocket and LiveKit's signalling, while LiveKit media keeps
    /// flowing. After the reconnect the app takes its seat back and stays
    /// in the call, hearing the peer.
    @MainActor
    func testCallSurvivesAReconnect() async throws {
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"))
        signIn()
        app.buttons["channel-General Voice"].tap()
        let join = app.buttons["joinVoice"]
        XCTAssertTrue(join.waitForExistence(timeout: 10), app.debugDescription)
        join.tap()
        let tone = element("voiceMember-Tone")
        XCTAssertTrue(app.buttons["toggleMicrophone"].waitForExistence(timeout: 20), app.debugDescription)
        await waitForValue(tone, "Speaking", timeout: 20)
        app.navigationBars.buttons.firstMatch.tap()

        let down = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
            .appendingPathComponent("proxy-down")
        try Data().write(to: down)
        addTeardownBlock { try? FileManager.default.removeItem(at: down) }
        let reconnecting = element("reconnecting")
        XCTAssertTrue(reconnecting.waitForExistence(timeout: 10), app.debugDescription)
        try FileManager.default.removeItem(at: down)
        XCTAssertTrue(reconnecting.waitForNonExistence(timeout: 30), app.debugDescription)

        app.buttons["openVoice"].tap()
        XCTAssertTrue(app.buttons["toggleMicrophone"].waitForExistence(timeout: 10), app.debugDescription)
        let mine = app.descendants(matching: .any).matching(identifier: "voiceMember-RipcordUser")
        XCTAssertTrue(mine.firstMatch.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(mine.count, 1, app.debugDescription)
        await waitForValue(tone, "Speaking", timeout: 30)
        XCTAssertTrue(app.buttons["toggleMicrophone"].exists, "the call ended after the reconnect")
        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(app.buttons["toggleMicrophone"].waitForNonExistence(timeout: 10))
    }
}
