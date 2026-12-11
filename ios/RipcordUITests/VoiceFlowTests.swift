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
    func testListenOnlyHasNoMicrophoneControl() throws {
        try launchFresh()
        signIn()
        app.buttons["channel-stage"].tap()
        let join = app.buttons["joinVoice"]
        XCTAssertTrue(join.waitForExistence(timeout: 10), app.debugDescription)
        join.tap()
        XCTAssertTrue(element("listenOnly").waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertFalse(app.buttons["toggleMicrophone"].exists)
        XCTAssertTrue(app.buttons["toggleDeafen"].exists)
        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(element("listenOnly").waitForNonExistence(timeout: 10))
    }
}
