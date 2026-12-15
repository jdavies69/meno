import Foundation
import MenoEngine

/// How engine values are worded. Nothing here computes a value; it only
/// chooses the words and the rounding.
enum Format {
    /// "4.2 days", "3 hours", "12 minutes".
    static func span(ms: Int64) -> String {
        let s = Double(max(ms, 0)) / 1000
        func plural(_ n: Double, _ unit: String, decimals: Int) -> String {
            let text = String(format: "%.\(decimals)f", n)
            return "\(text) \(unit)\(text == "1" ? "" : "s")"
        }
        if s < 90 { return plural(s.rounded(), "second", decimals: 0) }
        if s < 5400 { return plural((s / 60).rounded(), "minute", decimals: 0) }
        if s < 129_600 { return plural((s / 3600).rounded(), "hour", decimals: 0) }
        return plural(s / 86_400, "day", decimals: 1)
    }

    /// "in 4.2 days", "now", "2 hours ago".
    static func due(at: Int64?, now: Int64) -> String {
        guard let at else { return "Not scheduled" }
        let delta = at - now
        if abs(delta) < 60_000 { return "Now" }
        return delta > 0 ? "In \(span(ms: delta))" : "Due \(span(ms: -delta)) ago"
    }

    static func percent(_ value: Double) -> String {
        "\(Int((value * 100).rounded()))%"
    }

    static func days(_ value: Float) -> String {
        value < 1 ? String(format: "%.1f hours", value * 24) : String(format: "%.1f days", value)
    }
}

extension Purpose {
    var label: String {
        switch self {
        case .placement: "Placement"
        case .introduce: "New"
        case .review: "Review"
        case .remediate: "Prerequisite check"
        }
    }
}

extension ProbeKind {
    var label: String {
        switch self {
        case .predict: "Predict"
        case .explainWhy: "Explain why"
        case .debugFlaw: "Find the flaw"
        case .edgeCase: "Edge case"
        case .devilsAdvocate: "Devil's advocate"
        case .connect: "Connect"
        case .apply: "Apply"
        }
    }
}

extension KcKind {
    var label: String {
        switch self {
        case .fact: "Fact"
        case .procedure: "Procedure"
        case .mentalModel: "Mental model"
        }
    }
}

extension Rating {
    var label: String {
        switch self {
        case .again: "Again"
        case .hard: "Hard"
        case .good: "Good"
        case .easy: "Easy"
        }
    }
}

extension Verdict {
    var label: String {
        switch self {
        case .pass: "Correct"
        case .vague: "Partial"
        case .wrong: "Not right"
        case .gaveUp: "Skipped"
        }
    }
}

extension MenoError {
    var message: String {
        switch self {
        case .Model(let message), .NotConfigured(let message), .Failed(let message): message
        }
    }

    var needsSettings: Bool {
        if case .NotConfigured = self { return true }
        return false
    }
}

/// An error as the learner should read it.
func describe(_ error: Error) -> String {
    (error as? MenoError)?.message ?? error.localizedDescription
}
