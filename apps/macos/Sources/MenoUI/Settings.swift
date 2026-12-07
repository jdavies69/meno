import Foundation
import MenoEngine
import Observation
import SwiftUI

public enum Appearance: String, CaseIterable, Identifiable, Sendable {
    case system, light, dark

    public var id: String { rawValue }

    var label: String {
        switch self {
        case .system: "System"
        case .light: "Light"
        case .dark: "Dark"
        }
    }

    var scheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}

/// Which hosted model to use. The offline sample is not offered here; it is
/// what `--demo` runs on.
enum ProviderChoice: String, CaseIterable, Identifiable {
    case anthropic, openAI

    var id: String { rawValue }

    var label: String {
        switch self {
        case .anthropic: "Anthropic"
        case .openAI: "OpenAI-compatible"
        }
    }

    var keyAccount: String {
        switch self {
        case .anthropic: "anthropic-api-key"
        case .openAI: "openai-api-key"
        }
    }

    var environmentKey: String {
        switch self {
        case .anthropic: "ANTHROPIC_API_KEY"
        case .openAI: "OPENAI_API_KEY"
        }
    }
}

/// Preferences. Everything but the API keys is kept in user defaults; the
/// keys are kept in the keychain.
@MainActor
@Observable
public final class SettingsStore {
    private let defaults: UserDefaults
    /// The demo neither reads nor writes anything outside its own run.
    let demo: Bool

    var provider: ProviderChoice { didSet { save("provider", provider.rawValue) } }
    var modelOverride: String { didSet { save("model", modelOverride) } }
    var baseURL: String { didSet { save("baseURL", baseURL) } }
    var refusalFallback: Bool { didSet { save("refusalFallback", refusalFallback) } }
    var databasePath: String { didSet { save("databasePath", databasePath) } }
    var showConfidence: Bool { didSet { save("showConfidence", showConfidence) } }
    var appearance: Appearance { didSet { save("appearance", appearance.rawValue) } }
    /// The course to open on launch.
    var lastCourse: Int64? { didSet { save("lastCourse", lastCourse) } }

    /// Whether a key is stored, per provider. The key itself is never held here.
    private(set) var hasStoredKey: [ProviderChoice: Bool] = [:]

    public init(demo: Bool, defaults: UserDefaults = .standard) {
        self.demo = demo
        self.defaults = defaults
        let env = ProcessInfo.processInfo.environment
        func string(_ key: String) -> String? { demo ? nil : defaults.string(forKey: key) }
        provider = string("provider").flatMap(ProviderChoice.init) ?? (env["MENO_PROVIDER"] == "openai" ? .openAI : .anthropic)
        modelOverride = string("model") ?? env["MENO_MODEL"] ?? ""
        baseURL = string("baseURL") ?? env["OPENAI_BASE_URL"] ?? ""
        refusalFallback = demo || defaults.object(forKey: "refusalFallback") == nil ? env["MENO_NO_FALLBACK"] == nil : defaults.bool(forKey: "refusalFallback")
        databasePath = string("databasePath") ?? defaultDatabasePath()
        showConfidence = demo || defaults.object(forKey: "showConfidence") == nil ? true : defaults.bool(forKey: "showConfidence")
        appearance = string("appearance").flatMap(Appearance.init) ?? .system
        lastCourse = demo ? nil : defaults.object(forKey: "lastCourse") as? Int64
        if !demo {
            for choice in ProviderChoice.allCases {
                hasStoredKey[choice] = Keychain.read(choice.keyAccount) != nil
            }
        }
    }

    private func save(_ key: String, _ value: Any?) {
        guard !demo else { return }
        defaults.set(value, forKey: key)
    }

    /// Put a key in the keychain, or remove it when `key` is empty.
    func storeKey(_ key: String, for choice: ProviderChoice) -> Bool {
        guard !demo, Keychain.write(choice.keyAccount, key) else { return false }
        hasStoredKey[choice] = !key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        return true
    }

    /// The key came from the environment, not the keychain.
    var usingEnvironmentKey: Bool {
        hasStoredKey[provider] != true && ProcessInfo.processInfo.environment[provider.environmentKey]?.isEmpty == false
    }

    /// What to hand the engine. The key is read here, passed on, and dropped.
    func modelConfig() -> ModelConfig {
        if demo {
            return ModelConfig(provider: .offline, apiKey: nil, model: nil, baseUrl: nil, refusalFallback: true)
        }
        let key = Keychain.read(provider.keyAccount) ?? ProcessInfo.processInfo.environment[provider.environmentKey]
        return ModelConfig(
            provider: provider == .anthropic ? .anthropic : .openAiCompatible,
            apiKey: key,
            model: modelOverride,
            baseUrl: baseURL,
            refusalFallback: refusalFallback
        )
    }
}
