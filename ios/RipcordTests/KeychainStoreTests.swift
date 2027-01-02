import XCTest

@testable import Ripcord

final class KeychainStoreTests: XCTestCase {
    private var store: KeychainStore!

    override func setUpWithError() throws {
        store = KeychainStore(service: "nz.ripcord.tests.\(UUID().uuidString)")
    }

    override func tearDownWithError() throws {
        try store.clear()
    }

    func testEmptyStoreLoadsNothingAndClearsQuietly() throws {
        XCTAssertNil(try store.load())
        XCTAssertNoThrow(try store.clear())
    }

    func testSaveReplacesTheSessionUntilCleared() throws {
        let first = SavedSession(
            serverURL: "https://a.example", tokens: Tokens(token: "a1", refreshToken: "r1"))
        let second = SavedSession(
            serverURL: "https://b.example", tokens: Tokens(token: "a2", refreshToken: "r2"))
        try store.save(first)
        XCTAssertEqual(try store.load(), first)
        // A refreshed pair must overwrite the spent one, not add a second item.
        try store.save(second)
        XCTAssertEqual(try store.load(), second)
        XCTAssertEqual(try store.load()?.tokens, Tokens(token: "a2", refreshToken: "r2"))
        try store.clear()
        XCTAssertNil(try store.load())
    }

    func testStoresWithDifferentServicesStayApart() throws {
        let other = KeychainStore(service: "\(store.service).other")
        defer { try? other.clear() }
        let session = SavedSession(
            serverURL: "https://a.example", tokens: Tokens(token: "a", refreshToken: "r"))
        try store.save(session)
        XCTAssertNil(try other.load())
        try other.clear()
        XCTAssertEqual(try store.load(), session)
    }
}

final class SessionModelTests: XCTestCase {
    func testServerAddressesNormalizeToAnHTTPSOrigin() {
        XCTAssertEqual(SessionModel.normalized(" https://chat.example/ "), "https://chat.example")
        XCTAssertEqual(SessionModel.normalized("chat.example:443"), "https://chat.example")
        XCTAssertNil(SessionModel.normalized("http://192.168.1.1:4993"))
        XCTAssertNil(SessionModel.normalized("https://other.example@chat.example"))
        XCTAssertNil(SessionModel.normalized("ftp://chat.example"))
        XCTAssertNil(SessionModel.normalized(""))
    }

    @MainActor
    func testAnOldHTTPServerRequiresFreshSignInAndKeepsTheKeychainEntry() async throws {
        let store = KeychainStore(service: "nz.ripcord.tests.\(UUID().uuidString)")
        defer { try? store.clear() }
        let old = SavedSession(serverURL: "http://old.invalid", tokens: Tokens(token: "a", refreshToken: "r"))
        try store.save(old)
        let model = SessionModel(store: store)
        await model.resume()
        XCTAssertEqual(model.phase, .signedOut)
        XCTAssertEqual(model.serverURL, old.serverURL)
        XCTAssertTrue(model.errorMessage?.contains("HTTPS") == true)
        XCTAssertEqual(try store.load(), old)
    }

    func testErrorsReadAsPlainMessages() {
        XCTAssertEqual(
            SessionModel.message(
                for: RipcordError.Api(
                    code: .unauthorized, message: "Invalid identity or password", field: nil,
                    retryAfterMs: nil)),
            "Invalid identity or password")
        XCTAssertEqual(
            SessionModel.message(
                for: RipcordError.Api(
                    code: .rateLimited, message: "slow down", field: nil, retryAfterMs: 1200)),
            "Too many attempts. Try again in 2 s.")
        XCTAssertEqual(
            SessionModel.message(for: RipcordError.Closed(code: 4001, reason: "spam")),
            "You are banned: spam")
        XCTAssertEqual(
            SessionModel.message(for: RipcordError.Closed(code: 4003, reason: "")),
            "Your session expired. Sign in again.")
        XCTAssertEqual(
            SessionModel.message(for: RipcordError.Network(message: "connection refused")),
            "Couldn’t connect securely. Check the address, connection and server certificate.")
        let redirect = "Use the final HTTPS server address instead of a redirect."
        let error: RipcordError = .Protocol(message: redirect)
        XCTAssertEqual(SessionModel.message(for: error), redirect)
    }
}
