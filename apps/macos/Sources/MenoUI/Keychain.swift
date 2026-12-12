import Foundation
import Security

/// Stores API keys and ChatGPT session credentials in Keychain.
enum Keychain {
    static let service = "app.meno.Meno"

    private static func query(_ account: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service, kSecAttrAccount: account]
    }

    /// Whether an item is stored. This asks for no secret, so macOS never
    /// prompts for it; reading the secret can.
    static func exists(_ account: String) -> Bool {
        var q = query(account)
        q[kSecReturnAttributes] = true
        q[kSecMatchLimit] = kSecMatchLimitOne
        var item: CFTypeRef?
        return SecItemCopyMatching(q as CFDictionary, &item) == errSecSuccess
    }

    /// The stored secret. macOS ties an item to the exact build that saved
    /// it unless the app is signed by an Apple developer team, so a rebuilt
    /// app is asked for permission here. Call it once and keep the answer.
    static func read(_ account: String) -> String? {
        var q = query(account)
        q[kSecReturnData] = true
        q[kSecMatchLimit] = kSecMatchLimitOne
        var item: CFTypeRef?
        guard SecItemCopyMatching(q as CFDictionary, &item) == errSecSuccess, let data = item as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    /// Store `value`, or remove the item when it is empty. Returns false if
    /// the keychain refused.
    @discardableResult
    static func write(_ account: String, _ value: String, label: String = "Meno API key") -> Bool {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            let status = SecItemDelete(query(account) as CFDictionary)
            return status == errSecSuccess || status == errSecItemNotFound
        }
        let data = Data(trimmed.utf8)
        let updated = SecItemUpdate(query(account) as CFDictionary, [kSecValueData: data] as CFDictionary)
        if updated == errSecSuccess { return true }
        guard updated == errSecItemNotFound else { return false }
        var q = query(account)
        q[kSecValueData] = data
        q[kSecAttrLabel] = label
        return SecItemAdd(q as CFDictionary, nil) == errSecSuccess
    }
}
