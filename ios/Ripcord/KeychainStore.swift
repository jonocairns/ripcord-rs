import Foundation
import Security

/// The server URL and tokens of the signed-in session, as the Keychain keeps
/// them.
struct SavedSession: Codable, Equatable, Sendable {
    var serverURL: String
    var token: String
    var refreshToken: String

    init(serverURL: String, tokens: Tokens) {
        self.serverURL = serverURL
        token = tokens.token
        refreshToken = tokens.refreshToken
    }

    var tokens: Tokens { Tokens(token: token, refreshToken: refreshToken) }
}

/// Keeps one `SavedSession` in the Keychain as a generic-password item that
/// stays on this device and is readable after the first unlock.
struct KeychainStore: Sendable {
    static let app = KeychainStore(service: "nz.ripcord.session")

    let service: String

    private var query: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: "session",
        ]
    }

    func load() throws -> SavedSession? {
        var query = query
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        try check(status)
        guard let data = result as? Data else { throw KeychainError(status: errSecDecode) }
        return try JSONDecoder().decode(SavedSession.self, from: data)
    }

    func save(_ session: SavedSession) throws {
        let data = try JSONEncoder().encode(session)
        let status = SecItemUpdate(
            query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        guard status == errSecItemNotFound else { return try check(status) }
        var item = query
        item[kSecValueData as String] = data
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        try check(SecItemAdd(item as CFDictionary, nil))
    }

    func clear() throws {
        let status = SecItemDelete(query as CFDictionary)
        if status != errSecItemNotFound { try check(status) }
    }

    private func check(_ status: OSStatus) throws {
        if status != errSecSuccess { throw KeychainError(status: status) }
    }
}

struct KeychainError: Error, Equatable {
    let status: OSStatus
}
