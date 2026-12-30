import XCTest
import os

/// Drives the app against the live server and fixture that
/// rust/scripts/e2e-ios.sh starts, which pass their details in the
/// environment.
class RipcordUITestCase: XCTestCase {
    var app: XCUIApplication!

    override func setUp() {
        continueAfterFailure = false
    }

    /// A value e2e-ios.sh passes, such as `RIPCORD_SERVER_URL`.
    func fixture(_ name: String) throws -> String {
        try XCTUnwrap(
            ProcessInfo.processInfo.environment[name],
            "run through rust/scripts/e2e-ios.sh, which passes \(name)")
    }

    /// Launches the app against the test server, or `serverURL`, with no
    /// saved session, and with `environment` for DEBUG test hooks.
    @MainActor
    func launchFresh(serverURL: String? = nil, environment: [String: String] = [:]) throws {
        app = XCUIApplication()
        app.launchEnvironment.merge(environment) { _, new in new }
        app.launchEnvironment["RIPCORD_SERVER_URL"] = try serverURL ?? fixture("RIPCORD_SERVER_URL")
        app.launchEnvironment["RIPCORD_RESET_SESSION"] = "1"
        // The simulator's audio I/O can time out on start; voice uses a tone
        // in place of the microphone and no speaker.
        app.launchEnvironment["RIPCORD_SYNTHETIC_AUDIO"] = "1"
        app.launch()
    }

    /// Create a disposable user, or supply the password of an existing one.
    @MainActor
    func signIn(_ identity: String? = nil, password: String? = nil) {
        let identity = identity ?? "ios-ui-\(UUID().uuidString.prefix(8).lowercased())"
        let create = app.segmentedControls.buttons["Create account"]
        XCTAssertTrue(create.waitForExistence(timeout: 15))
        if password == nil { create.tap() }
        let identityField = app.textFields["identity"]
        XCTAssertTrue(
            identityField.wait(for: \.isHittable, toEqual: true, timeout: 15), app.debugDescription)
        identityField.tap()
        // On a cold simulator the first tap can leave the field without
        // keyboard focus. Retry only the tap, before typing any credentials.
        let keyboard = app.keyboards.firstMatch
        if !keyboard.waitForExistence(timeout: 3) {
            identityField.tap()
            XCTAssertTrue(keyboard.waitForExistence(timeout: 5), app.debugDescription)
        }
        identityField.typeText(identity)
        let passwordField = app.secureTextFields["password"]
        passwordField.tap()
        passwordField.typeText("\(password ?? "\(identity)-password")\n")
        XCTAssertTrue(
            app.buttons["serverMenu"].waitForExistence(timeout: 20), app.debugDescription)
    }

    /// Opens a text channel and waits for its history.
    @MainActor
    func openChannel(_ name: String) {
        app.buttons["channel-\(name)"].tap()
        XCTAssertTrue(composer.waitForExistence(timeout: 10), app.debugDescription)
        let loaded = app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier == 'chatStart' OR identifier BEGINSWITH 'message-'"))
        XCTAssertTrue(loaded.firstMatch.waitForExistence(timeout: 10), app.debugDescription)
    }

    @MainActor
    var composer: XCUIElement {
        app.descendants(matching: .any).matching(identifier: "messageInput").firstMatch
    }

    /// Types `text` into the composer and sends it.
    @MainActor
    func send(_ text: String) {
        composer.tap()
        composer.typeText(text)
        app.buttons["sendMessage"].tap()
    }

    /// The message row whose text contains `text`.
    @MainActor
    func message(containing text: String) -> XCUIElement {
        app.descendants(matching: .any).matching(
            NSPredicate(format: "identifier BEGINSWITH 'message-' AND label CONTAINS %@", text)
        ).firstMatch
    }

    /// Waits until `element` matches `predicate`, such as on its label.
    @MainActor
    func waitUntil(_ element: XCUIElement, _ predicate: NSPredicate, timeout: TimeInterval = 15)
        async
    {
        await fulfillment(
            of: [XCTNSPredicateExpectation(predicate: predicate, object: element)], timeout: timeout)
    }

    /// Saves a simulator screenshot as `<name>.png` in
    /// `RIPCORD_SCREENSHOT_DIR` when set, and attaches it to the result.
    @MainActor
    func capture(_ name: String, screenshot: XCUIScreenshot = XCUIScreen.main.screenshot()) {
        let attachment = XCTAttachment(screenshot: screenshot)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        if let dir = ProcessInfo.processInfo.environment["RIPCORD_SCREENSHOT_DIR"], !dir.isEmpty {
            let url = URL(fileURLWithPath: dir).appendingPathComponent("\(name).png")
            do {
                try FileManager.default.createDirectory(
                    at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                try screenshot.pngRepresentation.write(to: url)
            } catch {
                XCTFail("saving \(url.path) failed: \(error)")
            }
        }
    }
}

/// The fixture's second member, signed in from the test process through the
/// app's Rust core, to post and type while a test watches the app, and to
/// hear who types. It connects to the server directly, past the fixture's
/// proxy.
struct Peer {
    let client: Client
    fileprivate let typing: TypingRecorder

    /// The fixture member's tokens, kept for the run. The server allows an
    /// account ten sign-ins in fifteen minutes, and more tests than that
    /// use this one.
    private static let memberTokens = OSAllocatedUnfairLock<Tokens?>(initialState: nil)

    /// Pass the app's test identity for another device on the same account.
    static func connect(identity: String? = nil) async throws -> Peer {
        let environment = ProcessInfo.processInfo.environment
        let url = try XCTUnwrap(environment["RIPCORD_SERVER_URL"])
        let auth = Auth(baseUrl: url)
        let tokens: Tokens
        if identity == nil, let kept = memberTokens.withLock({ $0 }) {
            tokens = kept
        } else {
            let response = try await auth.login(
                request: LoginRequest(
                    identity: try identity ?? XCTUnwrap(environment["RIPCORD_PEER_IDENTITY"]),
                    password: try identity.map { "\($0)-password" }
                        ?? XCTUnwrap(environment["RIPCORD_PEER_PASSWORD"]),
                    invite: nil, serverPassword: nil))
            guard case .ok(let fresh) = response else {
                throw PeerError(message: "the peer has 2FA")
            }
            tokens = fresh
            if identity == nil { memberTokens.withLock { $0 = fresh } }
        }
        let typing = TypingRecorder()
        switch await auth.connect(tokens: tokens, listener: typing) {
        case .connected(let client):
            return Peer(client: client, typing: typing)
        case .failed(let error, _):
            throw error
        }
    }

    /// Posts `content` in the text channel called `channel`.
    func send(_ content: String, in channel: String) async throws {
        _ = try await client.sendMessage(
            channelId: channelId(channel), content: content, files: [])
    }

    /// Tells the text channel called `channel` that the peer is typing.
    func signalTyping(in channel: String) async throws {
        try await client.signalTyping(channelId: channelId(channel))
    }

    /// Whether anyone else signalled typing in `channel` since the peer
    /// connected.
    func heardOthersTyping(in channel: String) throws -> Bool {
        let id = try channelId(channel)
        let me = client.state().me.id
        return typing.signals.withLock { $0.contains { $0.channelId == id && $0.userId != me } }
    }

    private func channelId(_ name: String) throws -> Int64 {
        try XCTUnwrap(client.state().channels.first { $0.name == name }?.id, name)
    }

    /// A member's user id by display name.
    func userId(named name: String) throws -> Int64 {
        try XCTUnwrap(client.state().members.first { $0.name == name }?.id, name)
    }
}

private struct PeerError: Error {
    let message: String
}

/// Keeps the typing signals the peer hears.
private final class TypingRecorder: ChangeListener {
    let signals = OSAllocatedUnfairLock<[(channelId: Int64, userId: Int64)]>(initialState: [])

    func changed() {}
    func message(event: MessageEvent) {
        if case .typing(let channelId, let userId) = event {
            signals.withLock { $0.append((channelId, userId)) }
        }
    }
}
