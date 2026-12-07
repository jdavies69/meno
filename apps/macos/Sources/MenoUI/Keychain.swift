import Foundation
import Security

/// API keys live in the keychain and nowhere else: not in preferences, not
/// in the database, not in a file.
enum Keychain {
    static let service = "app.meno.Meno"

    private static func query(_ account: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service, kSecAttrAccount: account]
    }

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
    static func write(_ account: String, _ value: String) -> Bool {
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
        q[kSecAttrLabel] = "Meno API key"
        return SecItemAdd(q as CFDictionary, nil) == errSecSuccess
    }
}
