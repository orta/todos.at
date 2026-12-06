import Foundation
import Security

/// Where a signed-in session is kept between launches: its tokens and the
/// private key they're bound to.
public protocol SessionStore: Sendable {
    func load() throws -> Data?
    func save(_ data: Data) throws
    func clear() throws
}

/// The Keychain: a generic password item, readable after the device's first
/// unlock so that background syncs can use it.
public struct KeychainSessionStore: SessionStore {
    public var service: String
    public var account: String
    /// A keychain access group to share the session with an app's
    /// extensions. `nil` for the app's own.
    public var accessGroup: String?

    public init(service: String, account: String = "atproto-session", accessGroup: String? = nil) {
        self.service = service
        self.account = account
        self.accessGroup = accessGroup
    }

    private var query: [String: Any] {
        var q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        if let accessGroup { q[kSecAttrAccessGroup as String] = accessGroup }
        return q
    }

    public func load() throws -> Data? {
        var q = query
        q[kSecReturnData as String] = true
        q[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(q as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw KeychainError(status: status) }
        return result as? Data
    }

    public func save(_ data: Data) throws {
        let update: [String: Any] = [kSecValueData as String: data]
        var status = SecItemUpdate(query as CFDictionary, update as CFDictionary)
        if status == errSecItemNotFound {
            var add = query
            add[kSecValueData as String] = data
            add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            add[kSecAttrLabel as String] = "\(service) (atproto)"
            status = SecItemAdd(add as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw KeychainError(status: status) }
    }

    public func clear() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw KeychainError(status: status) }
    }
}

public struct KeychainError: Error, CustomStringConvertible {
    public var status: OSStatus

    public var description: String {
        "Keychain error \(status): \(SecCopyErrorMessageString(status, nil) as String? ?? "unknown")"
    }
}

/// Keeps a session in memory only, for tests and previews.
public final class MemorySessionStore: SessionStore {
    private let data = Locked<Data?>(nil)

    public init() {}

    public func load() throws -> Data? { data.withLock { $0 } }
    public func save(_ data: Data) throws { self.data.withLock { $0 = data } }
    public func clear() throws { data.withLock { $0 = nil } }
}
