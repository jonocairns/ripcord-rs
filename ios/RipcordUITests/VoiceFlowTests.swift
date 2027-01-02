import AVFoundation
import XCTest

/// Voice against the live server's LiveKit, with ripcord-voice-peer ("Tone")
/// in General Voice publishing a 440 Hz tone, generated screen and camera.
final class VoiceFlowTests: RipcordUITestCase {
    @MainActor
    private func element(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: identifier).firstMatch
    }

    // A failed test's account can still have a seat during reconnect grace.
    // Only the face whose user ID matches the session gets the (you) marker.
    @MainActor
    private var myFaces: XCUIElementQuery {
        app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier BEGINSWITH 'voiceMember-' AND label CONTAINS ' (you)'"))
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
        return "join=\(button) error=\(failure) seat=\(myFaces.firstMatch.exists) "
            + "peer=\(element("voiceMember-Tone").exists) bar=\(app.buttons["openVoice"].exists) "
            + "listenOnly=\(element("listenOnly").exists)"
    }

    @MainActor
    private func tapJoin(capturePreview: Bool = false, listenOnly: Bool = false) {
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
        if listenOnly {
            XCTAssertTrue(app.staticTexts["Listen only"].exists)
            XCTAssertFalse(app.buttons["Mic on"].exists)
        } else {
            XCTAssertTrue(app.buttons["Muted"].isSelected)
            app.buttons["Mic on"].tap()
        }
        join.tap()
        // XCTest interrupts a failed main-actor test synchronously. Awaiting
        // another main-actor task in teardown would block that interruption.
        addTeardownBlock { [weak self] in
            guard let self, let run = testRun, run.totalFailureCount > 0, app.state == .runningForeground else { return }
            let leave = app.buttons["leaveVoice"]
            if leave.exists && leave.isHittable { leave.tap() }
        }
        let call = app.buttons["openVoice"]
        XCTAssertTrue(call.wait(for: \.isHittable, toEqual: true, timeout: 20), joinState())
        XCTAssertTrue(app.buttons["tabChannels"].isSelected)
        call.tap()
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
    private func assertVideoFlowing(_ phase: String, camera: Bool = false) async throws {
        let video = element(camera ? "cameraVideo" : "screenVideo")
        XCTAssertTrue(video.waitForExistence(timeout: 20), "\(phase) missing panel: \(watchState())")
        XCTAssertEqual(video.label, camera ? "Camera shared by Tone" : "Screen shared by Tone")
        waitForWatchState(
            video, NSPredicate(format: "value CONTAINS ' frames'"), timeout: 20, phase: "\(phase) frames")
        let first = try XCTUnwrap(decoded(video), "\(phase) missing first sample: \(watchState())")
        XCTAssertGreaterThan(first.width, 0, phase)
        XCTAssertGreaterThan(first.height, 0, phase)
        try await Task.sleep(for: .seconds(2))
        let later = try XCTUnwrap(decoded(video), "\(phase) missing second sample: \(watchState())")
        XCTAssertGreaterThan(later.frames, first.frames, "\(phase) frames stopped: \(watchState())")
        if camera { XCTAssertEqual(later.width * 3, later.height * 4, "Received the 16:9 screen instead of the camera") }
    }

    @MainActor
    private func shareCamera(front: Bool, menuScreenshot: Bool = false) {
        let share = app.buttons["shareCamera"]
        XCTAssertTrue(share.wait(for: \.isHittable, toEqual: true, timeout: 15))
        share.tap()
        let lens = app.buttons[front ? "Share front camera" : "Share rear camera"]
        XCTAssertTrue(lens.waitForExistence(timeout: 5))
        if menuScreenshot { capture("camera-menu") }
        lens.tap()
    }

    @MainActor
    private func startScreen() {
        let share = app.buttons["shareScreen"]
        XCTAssertTrue(share.wait(for: \.isHittable, toEqual: true, timeout: 15))
        share.tap()
        let confirm = app.buttons["confirmScreen"]
        XCTAssertTrue(confirm.waitForExistence(timeout: 5))
        confirm.tap()
        XCTAssertTrue(app.buttons["stopScreen"].wait(for: \.label, toEqual: "Screen live. Stop sharing", timeout: 15))
    }

    // A test that exits while sharing must not leave approvals for the next call.
    private func broadcastDirectory(in control: URL) throws -> URL {
        let directory = control.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        addTeardownBlock { try FileManager.default.removeItem(at: directory) }
        return directory
    }

    private func broadcasts(in directory: URL) throws -> [URL] {
        try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
            .filter { $0.lastPathComponent.hasPrefix("live-") }
    }

    // Expansion and screenshots can consume the entire three-second window.
    // Start each interaction from hidden controls, then reveal them ourselves.
    @MainActor
    private func revealControls(_ expanded: XCUIElement) -> XCUIElement {
        let close = app.buttons["closeScreenPlayer"]
        XCTAssertTrue(close.waitForNonExistence(timeout: 6), "Controls never auto-hid")
        expanded.tap()
        XCTAssertTrue(close.wait(for: \.isHittable, toEqual: true, timeout: 3))
        return close
    }

    @MainActor
    func testScreenBroadcastConsentAndStop() async throws {
        let control = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
        let directory = try broadcastDirectory(in: control)
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"), environment: ["RIPCORD_SYNTHETIC_SCREEN": directory.path])
        let identity = "ios-share-\(UUID().uuidString.prefix(8).lowercased())"
        signIn(identity)
        let observer = try await Peer.connect(identity: identity).client
        defer { observer.close() }
        let me = observer.state().me.id
        app.buttons["channel-General Voice"].tap()
        tapJoin()
        let share = app.buttons["shareScreen"]
        let stop = app.buttons["stopScreen"]
        XCTAssertTrue(share.waitForExistence(timeout: 15))
        capture("screen-off")
        share.tap()
        XCTAssertTrue(app.buttons["confirmScreen"].waitForExistence(timeout: 5))
        XCTAssertTrue(element("screenWarning").label.contains("notifications"))
        capture("screen-consent")
        XCTAssertTrue(try broadcasts(in: directory).isEmpty)
        XCTAssertFalse(observer.state().voice.contains { $0.userId == me && $0.state.sharingScreen })
        app.buttons["cancelScreen"].tap()
        XCTAssertFalse(stop.exists)

        startScreen()
        _ = try await nextSample(from: me, source: "Screenshare")
        XCTAssertTrue(observer.state().voice.contains { $0.userId == me && $0.state.sharingScreen && !$0.state.webcamEnabled })
        capture("screen-live")
        app.buttons["watch-Tone"].tap()
        try await assertVideoFlowing("Watching while sharing")
        app.buttons["expandScreen"].tap()
        XCTAssertTrue(app.buttons["closeScreenPlayer"].wait(for: \.isHittable, toEqual: true, timeout: 5))
        let expanded = element("expandedScreenVideo")
        XCTAssertTrue(expanded.waitForExistence(timeout: 5))
        let minimiseTop = revealControls(expanded).frame.minY
        // The covered voice bar remains in the accessibility tree behind the player.
        let stops = app.buttons.matching(identifier: "stopScreen").allElementsBoundByIndex
        let playerStop = try XCTUnwrap(stops.first(where: \.isHittable))
        XCTAssertLessThanOrEqual(playerStop.frame.maxY, minimiseTop)
        capture("screen-live-expanded")
        revealControls(expanded).tap()
        app.buttons["stopWatching"].tap()
        app.navigationBars.buttons.firstMatch.tap()
        let channel = app.buttons["channel-General Voice"]
        XCTAssertTrue(channel.waitForExistence(timeout: 10))
        XCUIDevice.shared.press(.home)
        let first = try await nextSample(from: me, source: "Screenshare")
        let later = try await nextSample(from: me, source: "Screenshare")
        XCTAssertGreaterThan(later.video, first.video)
        app.activate()
        XCTAssertTrue(channel.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(stop.wait(for: \.isHittable, toEqual: true, timeout: 5))
        capture("screen-dock")
        XCTAssertEqual(try broadcasts(in: directory).count, 1)
        stop.tap()
        XCTAssertTrue(stop.waitForNonExistence(timeout: 5))
        XCTAssertTrue(try broadcasts(in: directory).isEmpty)
        let stopped = try await nextSample(from: me, source: "Screenshare")
        let quiet = try await nextSample(from: me, source: "Screenshare")
        XCTAssertEqual(stopped.video, quiet.video)
        XCTAssertGreaterThan(quiet.mic, stopped.mic)
        app.buttons["openVoice"].tap()

        startScreen()
        // ReplayKit's broadcastFinished removes the current approval.
        try FileManager.default.removeItem(at: XCTUnwrap(broadcasts(in: directory).first))
        XCTAssertTrue(stop.waitForNonExistence(timeout: 5))
        XCTAssertTrue(element("screenNotice").waitForExistence(timeout: 5))
        capture("screen-interrupted")
        startScreen()
        let down = control.appendingPathComponent("proxy-down")
        defer { try? FileManager.default.removeItem(at: down) }
        try Data().write(to: down)
        XCTAssertTrue(stop.waitForNonExistence(timeout: 10))
        XCTAssertTrue(try broadcasts(in: directory).isEmpty)
        try FileManager.default.removeItem(at: down)
        await waitForValue(element("voiceMember-Tone"), "Speaking", timeout: 30)
        try await Task.sleep(for: .seconds(2))
        XCTAssertFalse(stop.exists)
        XCTAssertFalse(observer.state().voice.contains { $0.userId == me && $0.state.sharingScreen })
        let log = URL(fileURLWithPath: try fixture("RIPCORD_E2E_SERVER_LOG"))
        XCTAssertTrue(try String(contentsOf: log, encoding: .utf8).split(separator: "\n").contains {
            $0.contains("\"username\":\"\(identity)\"") && $0.contains("\"operation\":\"voice.screen\"")
                && $0.contains("\"stage\":\"capture\"") && $0.contains("\"reason\":\"interrupted\"")
        })
        app.buttons["leaveVoice"].tap()
    }

    @MainActor
    func testScreenOnlyGrantAndLeave() async throws {
        let control = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
        let directory = try broadcastDirectory(in: control)
        try launchFresh(environment: ["RIPCORD_SYNTHETIC_SCREEN": directory.path])
        let identity = "ios-stage-\(UUID().uuidString.prefix(8).lowercased())"
        signIn(identity)
        let observer = try await Peer.connect(identity: identity).client
        let flag = control.appendingPathComponent("stage-speaker")
        defer { try? FileManager.default.removeItem(at: flag); observer.close() }
        app.buttons["channel-stage"].tap()
        tapJoin(listenOnly: true)
        XCTAssertTrue(element("listenOnly").waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["shareScreen"].exists)
        let grant = Data("\(observer.state().me.id) screen".utf8)
        try grant.write(to: flag, options: .atomic)
        startScreen()
        XCTAssertFalse(app.buttons["shareCamera"].exists)
        XCTAssertFalse(app.buttons["toggleMicrophone"].exists)
        capture("screen-listen-only")
        try FileManager.default.removeItem(at: flag)
        XCTAssertTrue(element("screenNotice").waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["shareScreen"].waitForNonExistence(timeout: 10))
        XCTAssertFalse(app.buttons["stopScreen"].exists)
        XCTAssertTrue(try broadcasts(in: directory).isEmpty)
        capture("screen-revoked")
        try grant.write(to: flag, options: .atomic)
        startScreen()
        XCTAssertEqual(try broadcasts(in: directory).count, 1)
        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(app.buttons["stopScreen"].waitForNonExistence(timeout: 5))
        XCTAssertTrue(try broadcasts(in: directory).isEmpty)
    }

    @MainActor
    private func nextSample(from me: Int64, source: String, front: Bool? = nil) async throws -> (video: Int64, mic: Int64) {
        struct Stats: Decodable {
            struct Track: Decodable {
                let from, frames, width, height: Int64
                let source: String
                let live: Bool?
            }
            let received: [Track]
        }
        let log = URL(fileURLWithPath: try fixture("RIPCORD_E2E_PEER_LOG"))
        let file = try FileHandle(forReadingFrom: log)
        defer { try? file.close() }
        try file.seekToEnd()
        let start = ContinuousClock.now
        let deadline = start + .seconds(16)
        var samples: [String] = []
        while .now < deadline {
            for line in try file.readToEnd()?.split(separator: 10) ?? [] {
                guard let stats = try? JSONDecoder().decode(Stats.self, from: line) else { continue }
                let mine = stats.received.filter { $0.from == me }
                let track = mine.first { $0.source == source }
                let mic = mine.first { $0.source == "Microphone" }
                // The peer reports every five seconds. Never include IDs or raw log lines.
                let seconds = start.duration(to: .now).components.seconds
                let video = track.map { "\($0.width)x\($0.height) \($0.frames)f live=\($0.live?.description ?? "?")" } ?? "absent"
                samples.append("\(seconds)s mine=\(mine.count)/\(stats.received.count) \(video) mic=\(mic != nil)")
                guard let track, let mic, track.frames > 5 else { continue }
                if let front, track.width * (front ? 3 : 9) != track.height * (front ? 4 : 16) { continue }
                XCTAssertFalse(stats.received.contains { $0.from == me && $0.source == "ScreenshareAudio" })
                return (track.frames, mic.frames)
            }
            try await Task.sleep(for: .milliseconds(200))
        }
        let aspect = front.map { $0 ? "4:3" : "16:9" } ?? "any"
        let history = samples.isEmpty ? "no stats" : samples.joined(separator: "; ")
        XCTFail("\(source) timeout 16s (\(aspect), >5f, mic): \(history.prefix(240))")
        return (0, 0)
    }

    @MainActor
    func testBothCamerasAndWatchingAnotherCamera() async throws {
        try launchFresh(environment: ["RIPCORD_SYNTHETIC_CAMERA": "1"])
        let identity = "ios-cam-\(UUID().uuidString.prefix(8).lowercased())"
        signIn(identity)
        let observer = try await Peer.connect(identity: identity).client
        defer { observer.close() }
        let me = observer.state().me.id
        app.buttons["channel-General Voice"].tap()
        tapJoin()
        let watch = app.buttons["watchCamera-Tone"]
        XCTAssertTrue(watch.waitForExistence(timeout: 20))
        XCTAssertTrue(app.buttons["watch-Tone"].exists)
        capture("camera-off")

        // Read real decoded frames at the Rust peer. The front pattern is
        // 4:3 and the rear 16:9, independent of the preview and button state.
        func nextSample(front: Bool? = nil) async throws -> (camera: Int64, mic: Int64) {
            let sample = try await self.nextSample(from: me, source: "Camera", front: front)
            return (sample.video, sample.mic)
        }
        shareCamera(front: true, menuScreenshot: true)
        let preview = element("cameraPreview")
        XCTAssertTrue(preview.waitForExistence(timeout: 15))
        let front = try await nextSample(front: true)
        XCTAssertTrue(observer.state().voice.contains { $0.userId == me && $0.state.webcamEnabled && !$0.state.sharingScreen })
        capture("camera-front")
        app.buttons["flipCamera"].tap()
        let rear = try await nextSample(front: false)
        XCTAssertGreaterThan(rear.camera, front.camera)
        capture("camera-rear")
        watch.tap()
        try await assertVideoFlowing("Watching camera", camera: true)
        capture("camera-watching")
        app.buttons["expandScreen"].tap()
        XCTAssertTrue(element("expandedScreenVideo").waitForExistence(timeout: 5))
        capture("camera-expanded")
        app.buttons["closeScreenPlayer"].tap()
        app.buttons["stopCamera"].tap()
        XCTAssertTrue(preview.waitForNonExistence(timeout: 5))
        try await assertVideoFlowing("Stopped only local video", camera: true)
        let stopped = try await nextSample()
        let later = try await nextSample()
        XCTAssertEqual(stopped.camera, later.camera)
        XCTAssertGreaterThan(later.mic, stopped.mic)
        XCTAssertTrue(observer.state().voice.contains { $0.userId == me && !$0.state.webcamEnabled && !$0.state.micMuted })
        capture("camera-stopped")

        let control = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR"))
        let peer = try FileHandle(forUpdating: control.appendingPathComponent("voice-peer"))
        defer { try? peer.write(contentsOf: Data("unmute camera\n".utf8)); try? peer.close() }
        try peer.write(contentsOf: Data("mute camera\n".utf8))
        XCTAssertTrue(element("cameraVideo").waitForNonExistence(timeout: 10))
        XCTAssertFalse(watch.exists)
        app.buttons["watch-Tone"].tap()
        try await assertVideoFlowing("Screen remains available")
        try peer.write(contentsOf: Data("unmute camera\n".utf8))
        XCTAssertTrue(watch.waitForExistence(timeout: 10))
        watch.tap()
        try await assertVideoFlowing("Switch to camera", camera: true)
        XCTAssertFalse(element("screenVideo").exists)
        app.buttons["stopWatching"].tap()
        shareCamera(front: false)
        XCTAssertTrue(preview.waitForExistence(timeout: 10))
        let resumed = try await nextSample(front: false)
        XCTAssertGreaterThan(resumed.camera, later.camera)
        app.buttons["leaveVoice"].tap()
        XCTAssertTrue(preview.waitForNonExistence(timeout: 5))
    }

    @MainActor
    func testCameraAccessDeniedKeepsVoiceAndReportsSafeReason() async throws {
        try launchFresh(environment: ["RIPCORD_SYNTHETIC_CAMERA": "denied"])
        let identity = "ios-deny-\(UUID().uuidString.prefix(8).lowercased())"
        signIn(identity)
        app.buttons["channel-General Voice"].tap()
        tapJoin()
        shareCamera(front: true)
        XCTAssertTrue(element("cameraError").waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["stopCamera"].exists)
        await waitForValue(element("voiceMember-Tone"), "Speaking")
        capture("camera-denied")
        let log = URL(fileURLWithPath: try fixture("RIPCORD_E2E_SERVER_LOG"))
        let deadline = ContinuousClock.now + .seconds(15)
        while try !String(contentsOf: log, encoding: .utf8).split(separator: "\n").contains(where: {
            $0.contains("\"username\":\"\(identity)\"") && $0.contains("\"operation\":\"voice.camera\"")
                && $0.contains("\"stage\":\"permission\"") && $0.contains("\"reason\":\"forbidden\"")
        }) {
            guard .now < deadline else { XCTFail("Missing camera refusal at the API"); return }
            try await Task.sleep(for: .milliseconds(200))
        }
        app.buttons["leaveVoice"].tap()
    }

    @MainActor
    func testCameraGrantAndBackgroundStop() async throws {
        try launchFresh(environment: ["RIPCORD_SYNTHETIC_CAMERA": "1"])
        let identity = "ios-stage-\(UUID().uuidString.prefix(8).lowercased())"
        signIn(identity)
        let device = try await Peer.connect(identity: identity).client
        let id = device.state().me.id
        let flag = URL(fileURLWithPath: try fixture("RIPCORD_CONTROL_DIR")).appendingPathComponent("stage-speaker")
        defer { try? FileManager.default.removeItem(at: flag); device.close() }
        app.buttons["channel-stage"].tap()
        tapJoin(listenOnly: true)
        XCTAssertTrue(element("listenOnly").waitForExistence(timeout: 15))
        XCTAssertFalse(app.buttons["shareCamera"].exists)
        let grant = Data("\(id) video".utf8) // Webcam and Speak without Share Screen.
        try grant.write(to: flag, options: .atomic)
        shareCamera(front: false)
        let preview = element("cameraPreview")
        XCTAssertTrue(preview.waitForExistence(timeout: 15))
        try Data(String(id).utf8).write(to: flag, options: .atomic)
        XCTAssertTrue(preview.waitForNonExistence(timeout: 10))
        XCTAssertTrue(app.buttons["toggleMicrophone"].exists)
        XCTAssertTrue(app.buttons["shareCamera"].waitForNonExistence(timeout: 5))
        let notice = element("cameraInterrupted")
        XCTAssertTrue(notice.waitForExistence(timeout: 5))
        capture("camera-revoked")
        try grant.write(to: flag, options: .atomic)
        shareCamera(front: true)
        XCTAssertTrue(preview.waitForExistence(timeout: 15))
        XCTAssertFalse(notice.exists)
        XCUIDevice.shared.press(.home)
        try await Task.sleep(for: .seconds(1))
        app.activate()
        XCTAssertTrue(app.buttons["shareCamera"].waitForExistence(timeout: 10))
        XCTAssertFalse(preview.exists)
        XCTAssertTrue(notice.waitForExistence(timeout: 5))
        capture("camera-interrupted")
        app.buttons["leaveVoice"].tap()
    }

    /// Check the rendered picture, not the decoder: Tone paints the corners
    /// red, green, blue and yellow, right up to the source edges.
    @MainActor
    private func checkCorners(_ video: XCUIElement, source: CGSize, name: String, showingControls: Bool = false) throws {
        // Only reacquire if the controls expired during capture. Check pixels exactly once.
        var sample: (CGRect, XCUIScreenshot)?
        for _ in 0..<3 {
            let close = showingControls ? revealControls(video) : nil
            let frame = video.frame
            let screenshot = XCUIScreen.main.screenshot()
            if let close, !close.exists { continue }
            sample = (frame, screenshot)
            break
        }
        let (frame, screenshot) = try XCTUnwrap(sample, "\(name) controls hid during all three captures")
        capture(name, screenshot: screenshot)
        let bounds = app.frame
        XCTAssertTrue(bounds.contains(frame), name)
        let picture = AVMakeRect(aspectRatio: source, insideRect: frame).insetBy(dx: 3, dy: 3)
        let image = screenshot.image
        let context = try XCTUnwrap(CGContext(
            data: nil, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        func rgb(_ x: CGFloat, _ y: CGFloat) -> [Bool] {
            UIGraphicsPushContext(context)
            image.draw(in: CGRect(origin: CGPoint(x: -x, y: -y), size: bounds.size))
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
            try checkCorners(expanded, source: source, name: "full-\(label)", showingControls: true)
            XCTAssertTrue(app.buttons["closeScreenPlayer"].waitForNonExistence(timeout: 6))
            try checkCorners(expanded, source: source, name: "hidden-\(label)")
            revealControls(expanded).tap()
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
        let local = myFaces.firstMatch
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
        revealControls(expanded).tap()
        XCTAssertTrue(element("screenVideo").waitForExistence(timeout: 10))
        app.buttons["stopWatching"].tap()
        XCTAssertTrue(element("screenVideo").waitForNonExistence(timeout: 10), "Stop watch: \(watchState())")

        await waitForValue(microphone, "Unmuted")
        let position = local.frame.origin
        microphone.tap()
        await waitForValue(microphone, "Muted")
        await waitUntil(local, NSPredicate(format: "label CONTAINS 'Muted'"))
        XCTAssertEqual(local.frame.origin, position)
        // Manual rendering exercises the output preference without opening a device.
        let speaker = app.buttons["toggleSpeaker"]
        XCTAssertEqual(speaker.label, "Switch to earpiece")
        XCTAssertEqual(speaker.value as? String, "Speaker")
        XCTAssertGreaterThanOrEqual(min(speaker.frame.width, speaker.frame.height), 44)
        speaker.tap()
        await waitForValue(speaker, "Earpiece")
        XCTAssertEqual(speaker.label, "Switch to speaker")
        XCTAssertEqual(microphone.value as? String, "Muted")
        app.buttons["toggleDeafen"].tap()
        await waitUntil(local, NSPredicate(format: "label CONTAINS 'Deafened'"))
        XCTAssertEqual(local.frame.origin, position)
        capture("voice-deafened")
        speaker.tap()
        await waitForValue(speaker, "Speaker")
        XCTAssertEqual(app.buttons["toggleDeafen"].value as? String, "Deafened")
        app.buttons["toggleDeafen"].tap()
        await waitUntil(local, NSPredicate(format: "label CONTAINS 'Muted'"))

        // The channel list reflects the active call and the local controls.
        app.navigationBars.buttons.firstMatch.tap()
        let current = app.buttons["channel-General Voice"]
        XCTAssertTrue(current.waitForExistence(timeout: 10))
        await waitForValue(current, "In call")
        XCTAssertNotEqual(app.buttons["channel-General Voice 2"].value as? String, "In call")
        let mine = element("voiceSeat-\(identity)")
        let peer = element("voiceSeat-Tone")
        await waitUntil(mine, NSPredicate(format: "label CONTAINS 'Muted'"))
        await waitForValue(peer, "Speaking", timeout: 20)
        capture("channels-in-call")
        XCTAssertEqual(channels.frame.minY, tabsY, accuracy: 1)
        XCTAssertLessThan(microphone.frame.maxY, tabsY)
        peer.tap()
        app.buttons["Mute for me"].tap()
        XCTAssertTrue(app.buttons["Unmute for me"].waitForExistence(timeout: 5))
        capture("voice-muted-for-me")
        app.buttons["Close"].tap()
        await waitUntil(peer, NSPredicate(format: "label CONTAINS 'Muted for you'"))
        peer.tap()
        app.buttons["Unmute for me"].tap()
        app.buttons["Close"].tap()
        await waitUntil(peer, NSPredicate(format: "exists == true AND NOT (label CONTAINS 'Muted for you')"))
        app.buttons["tabYou"].tap()
        app.swipeUp()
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
        let identity = "ios-listen-\(UUID().uuidString.prefix(8).lowercased())"
        signIn(identity)
        app.buttons["channel-stage"].tap()
        tapJoin(listenOnly: true)
        let listenOnly = element("listenOnly")
        XCTAssertTrue(listenOnly.waitForExistence(timeout: 20), "No listen-only control: \(joinState())")
        let speaker = app.buttons["toggleSpeaker"]
        speaker.tap()
        await waitForValue(speaker, "Earpiece")
        XCTAssertFalse(app.buttons["toggleMicrophone"].exists)
        XCTAssertTrue(app.buttons["toggleDeafen"].exists)
        let face = myFaces.firstMatch
        await waitUntil(face, NSPredicate(format: "label CONTAINS 'Listen only' AND NOT (label CONTAINS 'Muted')"))
        capture("voice-listen-only")
        // Nothing of ours reaches the room.
        try await Task.sleep(for: .seconds(2))
        XCTAssertEqual(listenOnly.value as? String, "Not publishing")
        app.navigationBars.buttons.firstMatch.tap()
        let seat = element("voiceSeat-\(identity)")
        XCTAssertTrue(seat.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(seat.label.contains("Listen only"), seat.label)
        app.buttons["channel-General Voice 2"].tap()
        let join = app.buttons["joinVoice"]
        XCTAssertTrue(join.waitForExistence(timeout: 5))
        XCTAssertEqual(join.label, "Switch to General Voice 2")
        XCTAssertTrue(app.buttons["Muted"].isSelected)
        capture("voice-switch")
        join.tap()
        await waitForValue(app.buttons["toggleMicrophone"], "Muted", timeout: 20)
        XCTAssertEqual(app.buttons["openVoice"].label, "Voice connected to General Voice 2")
        app.buttons["channel-General Voice 2"].tap()
        XCTAssertTrue(app.buttons["Open call"].waitForExistence(timeout: 5))
        capture("voice-joined-room")
        app.buttons["Leave voice"].tap()
        XCTAssertTrue(app.buttons["openVoice"].waitForNonExistence(timeout: 10))
    }

    /// The proxy cuts both the app WebSocket and LiveKit signalling. Test
    /// a restored seat and a new one after the server's grace expires.
    @MainActor
    func testCallSurvivesAReconnect() async throws {
        try launchFresh(serverURL: fixture("RIPCORD_PROXY_URL"), environment: ["RIPCORD_SYNTHETIC_CAMERA": "1"])
        signIn()
        app.buttons["channel-General Voice"].tap()
        tapJoin()
        let tone = element("voiceMember-Tone")
        XCTAssertTrue(
            app.buttons["toggleMicrophone"].waitForExistence(timeout: 20), "No mic after 20s: \(joinState())")
        await waitForValue(tone, "Speaking", timeout: 20)
        let watch = app.buttons["watch-Tone"]
        XCTAssertTrue(watch.waitForExistence(timeout: 10), "Before outage: \(watchState())")
        shareCamera(front: true)
        XCTAssertTrue(element("cameraPreview").waitForExistence(timeout: 15))
        let speaker = app.buttons["toggleSpeaker"]
        speaker.tap()
        await waitForValue(speaker, "Earpiece")
        app.buttons["stopCamera"].tap()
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
            XCTAssertEqual(speaker.value as? String, "Earpiece", phase)
        }

        try Data().write(to: down)
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertEqual(bar.label, connected, "The bar flashed before the first retries")
        XCUIDevice.shared.press(.home)
        try await Task.sleep(for: .milliseconds(2500))
        app.activate()
        XCTAssertEqual(bar.label, "Reconnecting to General Voice", "Returning restarted the call’s grace period")
        try await resumeCall("Short outage")
        XCTAssertTrue(myFaces.firstMatch.waitForExistence(timeout: 10), "No current seat after reconnect")
        XCTAssertEqual(myFaces.count, 1, "Expected exactly one current seat after reconnect")
        try await assertVideoFlowing("Short reconnect")
        XCTAssertFalse(app.buttons["stopCamera"].exists)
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
