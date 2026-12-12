import SwiftUI
import MenoEngine

/// Authorization belongs to one review, never to a cached label or a row position.
struct RecoveryDecision {
    enum Action { case ordinary, acknowledged }
    enum Gate { case blocked, ordinary, warning }
    let id = UUID()
    let version: HistoryVersion
    private(set) var gate: Gate
    var acknowledged = false

    init(_ version: HistoryVersion, requiresPreview: Bool) {
        self.version = version
        gate = requiresPreview ? .blocked : .ordinary
    }

    mutating func finish(_ evidence: HistoryEvidence?) {
        acknowledged = false
        guard let evidence else { gate = .blocked; return }
        gate = evidence.limited || evidence.unconfirmed ? .warning : .ordinary
    }

    func allows(_ action: Action, enabled: Bool, versions: [HistoryVersion]) -> Bool {
        guard enabled, versions.contains(version) else { return false }
        switch action {
        case .ordinary: return gate == .ordinary
        case .acknowledged: return gate == .warning && acknowledged
        }
    }
}

/// A version is addressed by its immutable digest, even if sync refreshes the list.
public struct RecoveryList: View {
    let versions: [HistoryVersion]
    let enabled: Bool
    private let preview: ((String) async -> HistoryEvidence?)?
    @State private var summaries: [String: String] = [:]
    private struct Check: Equatable {
        let id: UUID
        let hash: String
    }
    @State private var checking: Check?
    let recover: (HistoryVersion) -> Void
    @Binding private var reviewing: Bool
    @State private var selection: RecoveryDecision?

    public init(versions: [HistoryVersion], enabled: Bool, reviewing: Binding<Bool> = .constant(false), preview: ((String) async -> HistoryEvidence?)? = nil, recover: @escaping (HistoryVersion) -> Void) {
        self.preview = preview
        self._reviewing = reviewing
        self.versions = versions
        self.enabled = enabled
        self.recover = recover
    }

    private var flexibleActions: AnyLayout {
        #if os(iOS) || MENO_PAD_CHECK
        AnyLayout(FlowRow(spacing: 8))
        #else
        AnyLayout(HStackLayout())
        #endif
    }

    private func status(_ v: HistoryVersion) -> String {
        if v.deleted { return v.conflict ? "Offline edits after deletion" : "Deleted course" }
        if v.current { return "Current local version" }
        return v.conflict ? "Conflicting edits" : "Earlier version"
    }

    private func cancel() {
        checking = nil
        selection = nil
    }

    private func confirm(_ id: UUID, _ action: RecoveryDecision.Action) {
        guard let selection, selection.id == id, checking == nil,
              selection.allows(action, enabled: enabled, versions: versions) else { return }
        cancel()
        recover(selection.version)
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if preview != nil {
                Text("More events can still mean fewer reviews. Compare the records before recovering a copy. Reviews include missed attempts.")
                    .font(.callout)
            }
            if let decision = selection, versions.contains(decision.version) {
                let selected = decision.version
                Text("Recover “\(selected.title)” as a separate course?").font(.headline)
                details(selected)
                Text("The original stays as it is. To back out, archive the recovered copy in Courses.")
                if decision.gate == .warning {
                    Toggle("I understand this history may be incomplete and have preserved both originals.", isOn: Binding(
                        get: { selection?.acknowledged == true },
                        set: { if selection?.id == decision.id { selection?.acknowledged = $0 } }
                    ))
                }
                let actions = flexibleActions
                actions {
                    Button("Cancel") { cancel() }.keyboardShortcut(.cancelAction)
                    #if os(iOS) || MENO_PAD_CHECK
                    .buttonStyle(SecondaryButtonStyle())
                    #endif
                    switch decision.gate {
                    case .blocked:
                        EmptyView()
                    case .ordinary:
                        Button("Recover copy") { confirm(decision.id, .ordinary) }
                            #if os(iOS) || MENO_PAD_CHECK
                            .buttonStyle(PrimaryButtonStyle())
                            #endif
                            .keyboardShortcut(.defaultAction)
                            .disabled(!enabled)
                    case .warning:
                        // Acknowledgment never assigns Return to this button.
                        Button("Recover incomplete copy") { confirm(decision.id, .acknowledged) }
                            .disabled(!enabled || !decision.acknowledged)
                    }
                }
            } else {
                ForEach(versions, id: \.hash) { version in
                    Divider()
                    Text(version.title).font(.headline)
                    details(version)
                    Button("Review version") {
                        let decision = RecoveryDecision(version, requiresPreview: preview != nil)
                        selection = decision
                        if preview != nil { checking = Check(id: decision.id, hash: version.hash) }
                    }
                        #if os(iOS) || MENO_PAD_CHECK
                        .buttonStyle(SecondaryButtonStyle())
                        #endif
                        .accessibilityLabel("Review \(version.title), \(status(version)), \(version.exam ? "exam readiness" : "deeper understanding"), \(version.events) events")
                        .keyboardShortcut(version.hash == versions.first?.hash ? KeyboardShortcut("r", modifiers: .command) : nil)
                        .disabled(!enabled || checking != nil)
                }
            }
        }
        .task(id: checking) {
            guard let checking, let preview else { return }
            let result = await preview(checking.hash)
            guard !Task.isCancelled, checking == self.checking else { return }
            summaries[checking.hash] = Self.summary(result)
            if selection?.id == checking.id { selection?.finish(result) }
            self.checking = nil
        }
        .onChange(of: selection?.id) { _, value in reviewing = value != nil }
        .onChange(of: versions) { _, updated in
            if let selection, !updated.contains(selection.version) { cancel() }
        }
        .onDisappear { reviewing = false; cancel(); summaries = [:] }
        .fixedSize(horizontal: false, vertical: true)
    }

    static func summary(_ evidence: HistoryEvidence?) -> String {
        guard let evidence else {
            return "Review evidence unavailable. Keep both originals and check a safety copy."
        }
        let count = evidence.reviews == 1 ? "1 recorded review" : "\(evidence.reviews) recorded reviews"
        let recall = evidence.recalled == 1 ? "1 successful recall" : "\(evidence.recalled) successful recalls"
        let note: String
        if evidence.unconfirmed {
            note = "An answer or correction lacks matching evidence. Keep both originals and check safety copies."
        } else if evidence.limited {
            note = "Some question or marking details are unavailable."
        } else {
            note = "No missing submission detected in the available records."
        }
        return "\(count) · \(recall)\n\(note)"
    }

    private func details(_ v: HistoryVersion) -> some View {
        let date = Date(timeIntervalSince1970: Double(v.timestamp) / 1000)
        return VStack(alignment: .leading, spacing: 4) {
            Text("\(status(v)) · \(v.exam ? "Exam readiness" : "Deeper understanding")")
            Text("\(v.events) events · Last activity \(date.formatted()) · \(v.hash.prefix(8))")
                .font(.caption).foregroundStyle(.secondary)
            if preview != nil {
                if checking?.hash == v.hash {
                    Text("Checking recorded reviews…")
                } else if let summary = summaries[v.hash] {
                    Text(summary).font(.callout).fixedSize(horizontal: false, vertical: true)
                } else {
                    Button("Check reviews") { checking = Check(id: UUID(), hash: v.hash) }
                        .accessibilityLabel("Check reviews for version \(v.hash.prefix(8))")
                        .disabled(!enabled || checking != nil)
                }
            }
        }
    }
}
