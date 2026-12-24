import AVFoundation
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

    // CI keeps only the first line. Report fixed states, never raw labels or errors.
    @MainActor
    private func watchState() -> String {
        let watch = app.buttons["watch-Tone"]
        var action = "absent"
        if watch.exists {
            switch watch.label {
            case "Watch Tone’s screen": action = "watch"
            case "Stop watching Tone’s screen": action = "stop"
            default: action = "other"
            }
            action += " enabled=\(watch.isEnabled) hittable=\(watch.isHittable)"
        }
        return "action=\(action) panel=\(element("screenVideo").exists) stop=\(app.buttons["stopWatching"].exists) "
            + "peer=\(element("voiceMember-Tone").exists) bar=\(app.buttons["openVoice"].exists) "
            + "error=\(element("voiceError").exists)"
    }

    @MainActor
    private func waitForWatchState(
        _ target: XCUIElement, _ predicate: NSPredicate, timeout: TimeInterval, phase: String
    ) {
        let ready = XCTNSPredicateExpectation(predicate: predicate, object: target)
        if XCTWaiter().wait(for: [ready], timeout: timeout) != .completed {
            XCTFail("\(phase) timed out: \(watchState())")
        }
    }

    /// Sample twice after the event under test: the previous track's final
    /// frame or a stalled subscription must not count as recovered video.
    @MainActor
    private func assertVideoFlowing(_ phase: String) async throws {
        let video = element("screenVideo")
        XCTAssertTrue(video.waitForExistence(timeout: 20), "\(phase) missing panel: \(watchState())")
        XCTAssertTrue(video.label == "Screen shared by Tone", "\(phase) wrong screen label: \(watchState())")
        waitForWatchState(
            video, NSPredicate(format: "value CONTAINS ' frames'"), timeout: 20, phase: "\(phase) frames")
        let first = try XCTUnwrap(decoded(video), "\(phase) missing first sample: \(watchState())")
        XCTAssertGreaterThan(first.width, 0, phase)
        XCTAssertGreaterThan(first.height, 0, phase)
        try await Task.sleep(for: .seconds(2))
        let later = try XCTUnwrap(decoded(video), "\(phase) missing second sample: \(watchState())")
        XCTAssertGreaterThan(later.frames, first.frames, "\(phase) frames stopped: \(watchState())")
    }

    /// Check the rendered picture, not the decoder: Tone paints the corners
    /// red, green, blue and yellow, right up to the source edges.
    @MainActor
    private func checkCorners(_ video: XCUIElement, source: CGSize, name: String) throws {
        capture(name)
        let frame = video.frame
        XCTAssertTrue(app.frame.contains(frame), name)
        let picture = AVMakeRect(aspectRatio: source, insideRect: frame).insetBy(dx: 3, dy: 3)
        let image = XCUIScreen.main.screenshot().image
        let context = try XCTUnwrap(CGContext(
            data: nil, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        func rgb(_ x: CGFloat, _ y: CGFloat) -> [Bool] {
            UIGraphicsPushContext(context)
            image.draw(in: CGRect(origin: CGPoint(x: -x, y: -y), size: app.frame.size))
            UIGraphicsPopContext()
            let bytes = context.data!.assumingMemoryBound(to: UInt8.self)
            return (0..<3).map { bytes[$0] > 128 }
        }
        XCTAssertEqual(rgb(picture.minX, picture.minY), [true, false, false], "\(name) top left")
        XCTAssertEqual(rgb(picture.maxX, picture.minY), [false, true, false], "\(name) top right")
        XCTAssertEqual(rgb(picture.minX, picture.maxY), [false, false, true], "\(name) bottom left")
        XCTAssertEqual(rgb(picture.maxX, picture.maxY), [true, true, false], "\(name) bottom right")
    }

    @MainActor
    func testAllFourScreenCornersAtFit() async throws {
        defer { XCUIDevice.shared.orientation = .portrait }
        try launchFresh()
        signIn()
        app.buttons["channel-General Voice"].tap()
        tapJoin()
        let watch = app.buttons["watch-Tone"]
        XCTAssertTrue(watch.waitForExistence(timeout: 20))
        watch.tap()
        try await assertVideoFlowing("Marked screen")
        let inline = element("screenVideo")
        let size = try XCTUnwrap(decoded(inline))
        let source = CGSize(width: size.width, height: size.height)
        for orientation in [UIDeviceOrientation.portrait, .landscapeLeft] {
            XCUIDevice.shared.orientation = orientation
            let label = orientation.isPortrait ? "portrait" : "landscape"
            XCTAssertEqual(app.frame.height > app.frame.width, orientation.isPortrait)
            try checkCorners(inline, source: source, name: "inline-\(label)")
            app.buttons["expandScreen"].tap()
            let expanded = element("expandedScreenVideo")
            XCTAssertTrue(expanded.waitForExistence(timeout: 10))
            XCTAssertEqual(expanded.value as? String, "100 percent zoom")
            let close = app.buttons["closeScreenPlayer"]
            XCTAssertTrue(close.exists)
            try checkCorners(expanded, source: source, name: "full-\(label)")
            XCTAssertTrue(close.waitForNonExistence(timeout: 6))
            try checkCorners(expanded, source: source, name: "hidden-\(label)")
            expanded.tap()
            XCTAssertTrue(close.waitForExistence(timeout: 3))
            close.tap()
            XCTAssertTrue(inline.waitForExistence(timeout: 5))
        }
        app.buttons["leaveVoice"].tap()
    }

    @MainActor
    func testJoinHearWatchMuteDeafenAndLeave() async throws {
        try launchFresh()
        let identity = "ios-hear-\(UUID().uuidString.prefix(8).lowercased())"
        signIn(identity)
        // The list shows who sits in a voice channel before joining.
        XCTAssertTrue(element("voiceSeat-Tone").waitForExistence(timeout: 10), app.debugDescription)
        let channels = app.buttons["tabChannels"]
        let tabsY = channels.frame.minY

        app.buttons["channel-General Voice"].tap()
        tapJoin(capturePreview: true)

        // In the call with the peer, and hearing it: the speaking value
        // comes from the tone's decoded audio level.
        let tone = element("voiceMember-Tone")
        XCTAssertTrue(tone.waitForExistence(timeout: 20), "No peer after 20s: \(joinState())")
        let local = element("voiceMember-RipcordUser")
        XCTAssertTrue(local.waitForExistence(timeout: 10), "No seat after 10s: \(joinState())")
        let microphone = app.buttons["toggleMicrophone"]
        XCTAssertTrue(microphone.waitForExistence(timeout: 20), "No mic after 20s: \(joinState())")
        await waitForValue(tone, "Speaking", timeout: 20)
        // The level meter can fire before the SDK's next RTP statistics
        // sample. Wait for the server to observe playback before deafening.
        let log = URL(fileURLWithPath: try fixture("RIPCORD_E2E_SERVER_LOG"))
        let deadline = ContinuousClock.now + .seconds(15)
        while try !String(contentsOf: log, encoding: .utf8).split(separator: "\n").contains(where: {
            $0.contains("\"username\":\"\(identity)\"") && $0.contains("\"operation\":\"voice.join\"")
                && $0.contains("\"stage\":\"playback\"")
        }) {
            guard ContinuousClock.now < deadline else {
                XCTFail("Missing iOS voice.join playback at the API")
                return
            }
            try await Task.sleep(for: .milliseconds(250))
        }
        XCTAssertEqual(app.buttons["openVoice"].label, "Voice connected to General Voice")
        capture("voice-channel")

        // Watching the share decodes frames that keep coming.
        let watch = app.buttons["watch-Tone"]
        XCTAssertTrue(watch.waitForExistence(timeout: 10), "Initial watch: \(watchState())")
        XCTAssertTrue(tone.label.contains("Sharing screen"))
        XCTAssertGreaterThanOrEqual(watch.frame.height, 44)
        XCTAssertLessThan(watch.frame.maxY, tone.frame.minY)
        XCTAssertFalse(app.staticTexts["Listening"].exists)
        watch.tap()
        try await assertVideoFlowing("Initial watch")
        XCTAssertFalse(watch.exists)
        capture("screen-share")
        app.buttons["expandScreen"].tap()
        let expanded = element("expandedScreenVideo")
        XCTAssertTrue(expanded.waitForExistence(timeout: 10))
        capture("screen-share-expanded")
        let close = app.buttons["closeScreenPlayer"]
        XCTAssertTrue(close.waitForNonExistence(timeout: 6), "Controls never auto-hid")
        expanded.tap()
        XCTAssertTrue(close.waitForExistence(timeout: 3))
        close.tap()
        XCTAssertTrue(element("screenVideo").waitForExistence(timeout: 10))
        app.buttons["stopWatching"].tap()
        XCTAssertTrue(element("screenVideo").waitForNonExistence(timeout: 10), "Stop watch: \(watchState())")

        await waitForValue(microphone, "Unmuted")
        let position = local.frame.origin
        microphone.tap()
        await waitForValue(microphone, "Muted")
        await waitUntil(local, NSPredicate(format: "label CONTAINS 'Muted'"))
        XCTAssertEqual(local.frame.origin, position)
        app.buttons["toggleDeafen"].tap()
        await waitUntil(local, NSPredicate(format: "label CONTAINS 'Deafened'"))
        XCTAssertEqual(local.frame.origin, position)
        capture("voice-deafened")
        app.buttons["toggleDeafen"].tap()
        await waitUntil(local, NSPredicate(format: "label CONTAINS 'Muted'"))

        // The channel list reflects the active call and the local controls.
        app.navigationBars.buttons.firstMatch.tap()
        let current = app.buttons["channel-General Voice"]
        XCTAssertTrue(current.waitForExistence(timeout: 10))
        await waitForValue(current, "In call")
        XCTAssertNotEqual(app.buttons["channel-General Voice 2"].value as? String, "In call")
        let mine = element("voiceSeat-RipcordUser")
        let peer = element("voiceSeat-Tone")
        await waitUntil(mine, NSPredicate(format: "label CONTAINS 'Muted'"))
        await waitForValue(peer, "Speaking", timeout: 20)
        capture("channels-in-call")
        XCTAssertEqual(channels.frame.minY, tabsY, accuracy: 1)
        XCTAssertLessThan(microphone.frame.maxY, tabsY)
        app.buttons["tabYou"].tap()
        XCTAssertTrue(app.buttons["signOutEverywhere"].waitForExistence(timeout: 5))
        app.buttons["About Ripcord"].tap()
        XCTAssertTrue(app.navigationBars["About"].waitForExistence(timeout: 5))
        XCTAssertTrue(microphone.isHittable)
        XCTAssertTrue(app.buttons["leaveVoice"].isHittable)
        capture("about-in-call")
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["tabYou"].isSelected)
        channels.tap()
        microphone.tap()
        await waitForValue(microphone, "Unmuted")
        await waitUntil(mine, NSPredicate(format: "NOT (label CONTAINS 'Muted')"))

        // Deafening stops what arrives and the microphone; undeafening
        // brings both back.
        let deafen = app.buttons["toggleDeafen"]
        deafen.tap()
        await waitForValue(deafen, "Deafened")
        await waitForValue(microphone, "Muted")
        await waitUntil(mine, NSPredicate(format: "label CONTAINS 'Deafened'"))
        deafen.tap()
        await waitForValue(deafen, "Listening")
        await waitForValue(microphone, "Unmuted")
        await waitUntil(mine, NSPredicate(format: "NOT (label CONTAINS 'Deafened' OR label CONTAINS 'Muted')"))
        await waitForValue(peer, "Speaking", timeout: 20)

        // Both bars must remain usable while typing in a call.
        openChannel("General Text")
        XCTAssertFalse(channels.exists)
        XCTAssertLessThanOrEqual(composer.frame.maxY, microphone.frame.minY)
        composer.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        composer.typeText("Still here")
        XCTAssertTrue(microphone.isHittable)
        XCTAssertLessThanOrEqual(app.buttons["sendMessage"].frame.maxY, microphone.frame.minY)
        capture("composer-in-call")
        app.buttons["dismissKeyboard"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        app.navigationBars.buttons.firstMatch.tap()
        app.buttons["tabMessages"].tap()
        XCTAssertTrue(app.buttons["openVoice"].isHittable)
        app.buttons["newMessage"].tap()
        XCTAssertTrue(app.buttons["recipient-Ava"].waitForExistence(timeout: 10))
        app.buttons["recipient-Ava"].tap()
        app.buttons["confirmRecipients"].tap()
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["toggleMicrophone"].exists, app.debugDescription)

        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(app.buttons["toggleMicrophone"].waitForNonExistence(timeout: 10))
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["tabMessages"].isSelected)
        channels.tap()
        XCTAssertTrue(peer.waitForExistence(timeout: 10))
        XCTAssertTrue(mine.waitForNonExistence(timeout: 10), "My seat remained after leaving voice")
        XCTAssertEqual(channels.frame.minY, tabsY, accuracy: 1)
        XCTAssertNotEqual(current.value as? String, "In call")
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
        let face = element("voiceMember-RipcordUser")
        await waitUntil(face, NSPredicate(format: "label CONTAINS 'Listen only' AND NOT (label CONTAINS 'Muted')"))
        capture("voice-listen-only")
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
        XCTAssertTrue(watch.waitForExistence(timeout: 10), "Before outage: \(watchState())")
        watch.tap()
        try await assertVideoFlowing("Before outage")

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

        let bar = app.buttons["openVoice"]
        let connected = "Voice connected to General Voice"
        func resumeCall(_ phase: String) async throws {
            let back = app.navigationBars.buttons.firstMatch
            XCTAssertTrue(back.wait(for: \.isHittable, toEqual: true, timeout: 5), phase)
            back.tap()
            let reconnecting = element("reconnecting")
            XCTAssertTrue(
                reconnecting.waitForExistence(timeout: 10),
                "\(phase): no reconnecting banner after 10s: \(bannerState())")
            XCTAssertEqual(bar.label, "Reconnecting to General Voice", phase)
            capture("voice-reconnecting")
            try FileManager.default.removeItem(at: down)
            XCTAssertTrue(
                reconnecting.waitForNonExistence(timeout: 40),
                "\(phase): reconnecting banner still visible after 40s: \(bannerState())")
            bar.tap()
            await waitForValue(tone, "Speaking", timeout: 30)
            XCTAssertTrue(bar.wait(for: \.label, toEqual: connected, timeout: 30), phase)
        }

        try Data().write(to: down)
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(bar.label, connected, "The bar flashed before the first retries")
        XCUIDevice.shared.press(.home)
        try await Task.sleep(for: .milliseconds(2500))
        app.activate()
        XCTAssertEqual(bar.label, "Reconnecting to General Voice", "Returning restarted the call’s grace period")
        try await resumeCall("Short outage")
        let mine = app.descendants(matching: .any).matching(identifier: "voiceMember-RipcordUser")
        XCTAssertTrue(mine.firstMatch.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(mine.count, 1, app.debugDescription)
        try await assertVideoFlowing("Short reconnect")
        capture("voice-recovered")
        XCTAssertTrue(app.buttons["toggleMicrophone"].exists, "the call ended after the reconnect")

        // Outlast the server's 60-second seat grace. Our new room sees
        // the peer's share initially muted, as on a desktop restart.
        try Data().write(to: down)
        try await Task.sleep(for: .seconds(67))
        try peer.write(contentsOf: mute)
        try await resumeCall("Past seat grace")
        let video = element("screenVideo")
        waitForWatchState(
            video, NSPredicate(format: "value == 'Waiting for video'"), timeout: 15, phase: "Muted replacement")
        XCTAssertFalse(watch.exists, "Muted replacement offered Watch: \(watchState())")
        // Keep the replacement muted past the old 15-second watch timeout.
        try await Task.sleep(for: .seconds(20))
        XCTAssertTrue(video.exists, "Lost the muted replacement after 20s: \(watchState())")
        try peer.write(contentsOf: unmute)
        try await assertVideoFlowing("Post-grace unmute")

        // Muting a publication already being watched is a normal stop.
        try peer.write(contentsOf: mute)
        XCTAssertTrue(video.waitForNonExistence(timeout: 5), "Publisher mute: \(watchState())")
        try peer.write(contentsOf: unmute)
        waitForWatchState(
            watch, NSPredicate(format: "exists == true AND isEnabled == true AND isHittable == true"),
            timeout: 10, phase: "Re-watch action")
        XCTAssertFalse(video.exists, "Panel returned before re-watch: \(watchState())")

        // An explicit stop during the outage wins over recovery.
        watch.tap()
        try await assertVideoFlowing("Manual re-watch")
        try Data().write(to: down)
        try await Task.sleep(for: .seconds(3))
        app.buttons["stopWatching"].tap()
        try await resumeCall("Explicit stop")
        XCTAssertTrue(watch.waitForExistence(timeout: 20), "After explicit stop: \(watchState())")
        XCTAssertFalse(video.exists, "Panel returned after explicit stop: \(watchState())")
        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(app.buttons["toggleMicrophone"].waitForNonExistence(timeout: 10))
    }
}
