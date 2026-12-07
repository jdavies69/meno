import MenoEngine
import SwiftUI

/// Study opens straight into whatever is due. One question at a time, the
/// question itself the largest thing on screen.
struct StudyView: View {
    @Bindable var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 15) {
            switch model.phase {
            case .loading:
                Waiting(text: "Finding what is due…")
            case .empty:
                EmptyCourse(model: model)
            case .failed(let problem):
                StepFailure(model: model, problem: problem)
            case .paused(let summary):
                SummaryCard(model: model, title: "Session paused", summary: summary, waitingUntil: nil, now: nil, paused: true)
            case .evaluated(let episode):
                SessionRail(progress: episode.progress, active: false)
                Evaluation(model: model, episode: episode)
            case .step(let step):
                stepView(step)
            }
        }
        .frame(maxWidth: Metrics.stageWidth, alignment: .leading)
        .animation(.easeOut(duration: 0.18), value: model.phase)
    }

    @ViewBuilder
    private func stepView(_ step: StudyStep) -> some View {
        switch step {
        case .probe(let probe):
            SessionRail(progress: probe.progress, active: true)
            if let placed = model.placed {
                PlacementDone(result: placed) { model.placed = nil }
            }
            ProbeHeader(probe: probe, placement: nil)
            History(turns: probe.turns)
            QuestionText(probe.question)
            Composer(model: model, placement: false)
        case .placement(let probe, let number, let limit):
            ProbeHeader(probe: probe, placement: (number, limit))
            QuestionText(probe.question)
            Composer(model: model, placement: true)
            Text("Placement finds what you already know so Meno can skip it. No marks are shown and nothing here counts against you.")
                .font(.ui(12.5))
                .foregroundStyle(Palette.muted)
        case .tell(let tell):
            SessionRail(progress: tell.progress, active: true)
            TellHeader(tell: tell)
            History(turns: tell.turns)
            TellCard(model: model, tell: tell)
        case .idle(let idle):
            SessionRail(progress: idle.progress, active: false)
            SummaryCard(
                model: model,
                title: idle.shortWait ? "Next question shortly" : "Caught up for now",
                summary: idle.summary,
                waitingUntil: idle.shortWait ? idle.untilMs : nil,
                now: idle.nowMs,
                paused: false
            )
        }
    }
}

// MARK: - Progress rail

/// One thin segment per episode: closed ones by how they went, then the one
/// in hand, then what is still queued.
private struct SessionRail: View {
    let progress: SessionProgress
    let active: Bool

    var body: some View {
        let queued = Int(progress.due + progress.readyNew)
        let waiting = min(max(queued - (active ? 1 : 0), 0), 24)
        HStack(spacing: 3) {
            ForEach(Array(progress.outcomes.suffix(24).enumerated()), id: \.offset) { _, recalled in
                segment(recalled ? Palette.success : Palette.warning)
            }
            if active { segment(Palette.primary) }
            ForEach(0..<waiting, id: \.self) { _ in segment(Palette.foreground.opacity(0.1)) }
            if progress.outcomes.isEmpty && !active && waiting == 0 { segment(Palette.foreground.opacity(0.1)) }
        }
        .frame(height: 3)
        .accessibilityHidden(true)
    }

    private func segment(_ colour: Color) -> some View {
        Capsule().fill(colour).frame(maxWidth: .infinity)
    }
}

// MARK: - Question

private struct KcStat: View {
    let kc: KcBrief

    var body: some View {
        HStack(spacing: 8) {
            Text(kc.title).font(.ui(12.5, weight: .medium)).lineLimit(1)
            Pips(level: kc.level, mastered: kc.level >= 4)
            if let recall = kc.recall {
                Text(Format.percent(recall)).font(.mono(11)).foregroundStyle(Palette.muted).fixedSize().help("Predicted recall right now")
            }
        }
        .foregroundStyle(Palette.muted)
    }
}

private struct ProbeHeader: View {
    let probe: ProbeView
    let placement: (number: UInt32, limit: UInt32)?

    var body: some View {
        // On one line when it fits; otherwise the component drops below the tags.
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .center, spacing: 6) {
                tags
                Spacer(minLength: 12)
                if placement == nil { KcStat(kc: probe.kc).fixedSize() }
            }
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 6) { tags }
                if placement == nil { KcStat(kc: probe.kc) }
            }
        }
    }

    @ViewBuilder
    private var tags: some View {
        if let placement {
            Tag(text: "Placement · \(placement.number) of at most \(placement.limit)", tone: .info)
        } else {
            Tag(text: probe.purpose.label, tone: probe.purpose == .remediate ? .warning : .plain)
        }
        Tag(text: probe.kind.label)
        if probe.retest {
            Tag(text: "Retest · new angle", tone: .info)
        } else if probe.depth > 0 {
            Tag(text: "Follow-up · depth \(probe.depth)/\(probe.maxDepth)", tone: .warning)
        }
        if probe.template {
            Tag(text: "Template question").help("Every question the model drafted was rejected by the checks, so a fixed template was used.")
        }
    }
}

private struct QuestionText: View {
    let text: String

    init(_ text: String) {
        self.text = text
    }

    var body: some View {
        Text(text)
            .font(.ui(20, weight: .medium))
            .tracking(-0.3)
            .lineSpacing(5)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .padding(.vertical, 6)
            .accessibilityAddTraits(.isHeader)
    }
}

/// Earlier exchanges in this episode, set small above the question in hand.
private struct History: View {
    let turns: [Turn]

    private static let ordinals = ["first", "second", "third", "fourth", "fifth"]

    var body: some View {
        if !turns.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                ForEach(Array(turns.enumerated()), id: \.offset) { index, turn in
                    let gaveUp = turn.verdict == .gaveUp
                    VStack(alignment: .leading, spacing: 5) {
                        Text(turn.question).font(.ui(13)).foregroundStyle(Palette.muted)
                        HStack(spacing: 6) {
                            Text(gaveUp ? "You asked for the source" : "Your \(Self.ordinals[min(index, 4)]) answer")
                                .font(.ui(12, weight: .medium))
                            if !gaveUp {
                                Text("· \(turn.verdict.label) · \(turn.hits)/\(turn.points) points")
                                    .font(.ui(12))
                                    .foregroundStyle(turn.verdict == .pass ? Palette.success : Palette.warning)
                            }
                        }
                        if !gaveUp {
                            Text(turn.answer).font(.ui(13)).lineLimit(4).foregroundStyle(Palette.foreground.opacity(0.85))
                        }
                    }
                    .padding(.leading, 12)
                    .overlay(alignment: .leading) {
                        Rectangle().fill(turn.verdict == .pass ? Palette.success : Palette.warning).frame(width: 2)
                    }
                }
            }
        }
    }
}

// MARK: - Composer

private struct Composer: View {
    @Bindable var model: AppModel
    let placement: Bool
    @FocusState private var focused: Bool

    private var empty: Bool { model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            editor
            if let problem = model.submitProblem {
                ProblemRow(model: model, problem: problem, note: "Your answer is still here. Try again when you are ready.")
                    .padding(.horizontal, 12)
                    .padding(.bottom, 10)
            }
            Rectangle().fill(Palette.hairline).frame(height: 1)
            footer
        }
        .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous)
                .strokeBorder(focused ? Palette.primary.opacity(0.55) : Palette.border, lineWidth: 1)
        )
        .onAppear { focused = true }
    }

    /// A text editor that grows with what is typed: an invisible copy of the
    /// text sets the height, and the editor fills it.
    private var editor: some View {
        ZStack(alignment: .topLeading) {
            Text(model.draft.isEmpty ? " " : model.draft + " ")
                .font(.ui(14))
                .lineSpacing(3)
                .padding(.horizontal, 5)
                .frame(maxWidth: .infinity, minHeight: 76, alignment: .topLeading)
                .hidden()
            TextEditor(text: $model.draft)
                .font(.ui(14))
                .lineSpacing(3)
                .scrollContentBackground(.hidden)
                .scrollDisabled(true)
                .focused($focused)
                .disabled(model.working)
                .accessibilityLabel("Your answer")
            if model.draft.isEmpty {
                Text("Explain in your own words — Meno checks your reasoning against the source rubric.")
                    .font(.ui(14))
                    .foregroundStyle(Palette.faint)
                    .padding(.horizontal, 5)
                    .allowsHitTesting(false)
            }
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 12)
    }

    private var footer: some View {
        HStack(spacing: 8) {
            if placement {
                Button("Skip placement") { Task { await model.skipPlacement() } }
                    .buttonStyle(SubtleButtonStyle())
                    .help("Treat everything as new and start learning")
            } else if model.settings.showConfidence {
                ConfidenceScale(value: $model.confidence)
            }
            Spacer(minLength: 8)
            Button("I don’t know") { Task { await model.giveUp() } }
                .buttonStyle(SubtleButtonStyle())
                .help(placement ? "Counts as not known yet" : "Show the source, then retest from another angle")
            Button {
                Task { await model.submit() }
            } label: {
                HStack(spacing: 7) {
                    if model.working {
                        ProgressView().controlSize(.small).tint(.white)
                        Text("Checking…")
                    } else {
                        Text("Check")
                        Text("⌘↵").font(.mono(11)).opacity(0.75)
                    }
                }
            }
            .buttonStyle(PrimaryButtonStyle())
            .keyboardShortcut(.return, modifiers: .command)
            .disabled(empty)
        }
        .disabled(model.working)
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
    }
}

/// Optional self-assessment. A low number softens the rating; a high one
/// never raises it. That rule is the engine's, and is only described here.
private struct ConfidenceScale: View {
    @Binding var value: UInt8?

    var body: some View {
        HStack(spacing: 7) {
            Text("Sure?").font(.ui(12)).foregroundStyle(Palette.muted)
            HStack(spacing: 3) {
                ForEach(UInt8(1)...UInt8(5), id: \.self) { n in
                    let on = value == n
                    Button {
                        value = on ? nil : n
                    } label: {
                        Text("\(n)")
                            .font(.mono(11, weight: .medium))
                            .foregroundStyle(on ? Color.white : Palette.muted)
                            .frame(width: 24, height: 24)
                            .background(on ? Palette.primary : Palette.secondary, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Confidence \(n) of 5")
                    .accessibilityAddTraits(on ? .isSelected : [])
                }
            }
        }
        .help("Optional. How sure are you, from 1 to 5? Being unsure lowers the rating of a correct answer; being sure never raises it.")
    }
}

// MARK: - Source

/// Verbatim source text, with the words the rubric rests on marked.
struct SourceQuote: View {
    let passages: [SourcePassage]

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(passages.enumerated()), id: \.offset) { _, passage in
                Text(Self.attributed(passage))
                    .font(.system(size: 14.5, design: .serif))
                    .lineSpacing(4.5)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
        }
        .padding(.leading, 14)
        .padding(.vertical, 2)
        .overlay(alignment: .leading) { Rectangle().fill(Palette.primary).frame(width: 2.5) }
    }

    private static func attributed(_ passage: SourcePassage) -> AttributedString {
        var out = AttributedString()
        for segment in passage.segments {
            var piece = AttributedString(segment.text)
            if segment.evidence {
                piece.backgroundColor = Palette.primary.opacity(0.2)
            }
            out.append(piece)
        }
        return out
    }

    /// "chunk 2 of 14", or a range when the passages span several.
    static func citation(_ passages: [SourcePassage]) -> String? {
        guard let first = passages.first else { return nil }
        let chunks = Set(passages.map(\.chunk)).sorted()
        let which = chunks.count == 1 ? "\(first.chunk + 1)" : "\(chunks.first! + 1)–\(chunks.last! + 1)"
        return "chunk \(which) of \(first.chunks)"
    }
}

struct EyebrowRow: View {
    let title: String
    var trailing: String?

    var body: some View {
        HStack {
            Eyebrow(text: title)
            Spacer()
            if let trailing { Text(trailing).font(.mono(10.5)).foregroundStyle(Palette.faint) }
        }
    }
}

private struct RubricRow: View {
    enum Mark {
        case hit, miss, neutral
    }

    let mark: Mark
    let text: String

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 9) {
            ZStack {
                Circle().fill(colour.tint)
                Image(systemName: symbol).font(.system(size: mark == .neutral ? 4.5 : 8.5, weight: .bold)).foregroundStyle(colour)
            }
            .frame(width: 17, height: 17)
            .alignmentGuide(.firstTextBaseline) { $0[.bottom] - 4 }
            Text(text).font(.ui(13.5)).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
        }
    }

    private var colour: Color {
        switch mark {
        case .hit: Palette.success
        case .miss: Palette.warning
        case .neutral: Palette.muted
        }
    }

    private var symbol: String {
        switch mark {
        case .hit: "checkmark"
        case .miss: "xmark"
        case .neutral: "circle.fill"
        }
    }
}

private struct Callout: View {
    let tone: Color
    let lead: String
    let text: String

    var body: some View {
        (Text(lead + " ").fontWeight(.semibold) + Text(text))
            .font(.ui(13))
            .foregroundStyle(tone)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 12)
            .padding(.vertical, 9)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(tone.tint, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

// MARK: - Tell

private struct TellHeader: View {
    let tell: TellView

    var body: some View {
        VStack(alignment: .leading, spacing: 15) {
            HStack(spacing: 6) {
                Tag(text: "Source", tone: .primary)
                Tag(text: reason)
                Spacer(minLength: 8)
                KcStat(kc: tell.kc)
            }
            if tell.turns.isEmpty {
                Text(tell.kc.statement)
                    .font(.ui(17, weight: .medium))
                    .lineSpacing(4)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private var reason: String {
        switch tell.reason {
        case .introduction: "First look"
        case .gaveUp: "You asked to see it"
        case .missed: "Follow-ups used up"
        }
    }
}

private struct TellCard: View {
    let model: AppModel
    let tell: TellView

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 13) {
                EyebrowRow(title: "Verbatim source passage", trailing: SourceQuote.citation(tell.source))
                SourceQuote(passages: tell.source)

                EyebrowRow(title: "A complete answer covers").padding(.top, 3)
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(Array(tell.rubric.enumerated()), id: \.offset) { _, point in
                        RubricRow(mark: .neutral, text: point)
                    }
                }

                if let triggered = tell.triggered {
                    Callout(tone: Palette.warning, lead: "Misconception detected:", text: triggered.belief)
                }
                ForEach(tell.watchFor.filter { $0 != tell.triggered }, id: \.id) { trap in
                    Callout(tone: Palette.warning, lead: "Watch for this trap:", text: trap.belief)
                }

                HStack {
                    Spacer()
                    Button {
                        Task { await model.acknowledgeSource() }
                    } label: {
                        HStack(spacing: 7) {
                            if model.working { ProgressView().controlSize(.small).tint(.white) }
                            Text("I’ve read it — retest from another angle")
                        }
                    }
                    .buttonStyle(PrimaryButtonStyle())
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(model.working)
                }
                .padding(.top, 2)
            }
        }
    }
}

// MARK: - Evaluation

private struct RatingPill: View {
    let rating: Rating

    var body: some View {
        let colour: Color = switch rating {
        case .easy, .good: Palette.success
        case .hard: Palette.warning
        case .again: Palette.destructive
        }
        Text(rating.label)
            .font(.mono(11.5, weight: .semibold))
            .foregroundStyle(colour)
            .padding(.horizontal, 9)
            .padding(.vertical, 3)
            .background(colour.tint, in: Capsule())
            .help("The rating the engine gave this episode. It sets the next review.")
    }
}

private struct Evaluation: View {
    let model: AppModel
    let episode: ClosedEpisode

    var body: some View {
        HStack(spacing: 6) {
            Tag(text: episode.purpose.label, tone: episode.purpose == .remediate ? .warning : .plain)
            if episode.told { Tag(text: "Source shown", tone: .info) }
            Spacer(minLength: 8)
            KcStat(kc: episode.kc)
        }
        History(turns: episode.turns)
        if !episode.question.isEmpty {
            Text(episode.question)
                .font(.ui(16, weight: .medium))
                .lineSpacing(4)
                .foregroundStyle(Palette.muted)
                .fixedSize(horizontal: false, vertical: true)
        }
        Card {
            VStack(alignment: .leading, spacing: 13) {
                header
                if let answer = episode.answer {
                    Text(answer)
                        .font(.ui(13.5))
                        .italic()
                        .foregroundStyle(Palette.muted)
                        .lineLimit(6)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }

                EyebrowRow(title: "Rubric verification", trailing: "\(episode.rubric.filter(\.hit).count)/\(episode.rubric.count) shown")
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(Array(episode.rubric.enumerated()), id: \.offset) { _, check in
                        RubricRow(mark: check.hit ? .hit : .miss, text: check.point ?? "A point you have not shown yet. It stays hidden until you reach it or see the source.")
                    }
                }

                if let misconception = episode.misconception {
                    Callout(
                        tone: Palette.warning,
                        lead: "Misconception logged:",
                        text: misconception.belief + (episode.prerequisiteChecks.isEmpty ? "" : " Meno will check \(episode.prerequisiteChecks.formatted(.list(type: .and))) next.")
                    )
                } else if !episode.prerequisiteChecks.isEmpty {
                    Callout(tone: Palette.warning, lead: "Prerequisite check next:", text: episode.prerequisiteChecks.formatted(.list(type: .and)) + ".")
                }

                if !episode.credited.isEmpty { fire }

                if !episode.source.isEmpty {
                    EyebrowRow(title: "Source passage (unlocked)", trailing: SourceQuote.citation(episode.source)).padding(.top, 3)
                    SourceQuote(passages: episode.source)
                }

                HStack(spacing: 8) {
                    Button("Inspect in skill map") {
                        model.selected = episode.kc.id
                        model.tab = .map
                    }
                    .buttonStyle(SubtleButtonStyle())
                    Spacer()
                    Button {
                        Task { await model.next() }
                    } label: {
                        HStack(spacing: 7) {
                            if model.working { ProgressView().controlSize(.small).tint(.white) }
                            Text("Next question")
                        }
                    }
                    .buttonStyle(PrimaryButtonStyle())
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(model.working)
                }
                .padding(.top, 2)
            }
        }
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            RatingPill(rating: episode.rating)
            Text(delta).font(.ui(13.5, weight: .medium))
            Spacer(minLength: 8)
            Text(nextReview).font(.ui(12.5)).foregroundStyle(Palette.muted)
        }
    }

    private var delta: String {
        let level = episode.levelBefore == episode.levelAfter ? "Level \(episode.levelAfter)" : "Level \(episode.levelBefore) → \(episode.levelAfter)"
        return "\(level) · \(episode.kc.levelLabel)"
    }

    private var nextReview: String {
        guard let due = episode.nextDueMs else { return "No review scheduled" }
        let delta = due - episode.nowMs
        return delta < 60_000 ? "Next review in a moment" : "Next review in \(Format.span(ms: delta))"
    }

    private var fire: some View {
        HStack(alignment: .firstTextBaseline, spacing: 9) {
            Text("FIRe")
                .font(.mono(10.5, weight: .semibold))
                .foregroundStyle(Palette.info)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(Palette.info.tint, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
            Text(episode.credited.map { String(format: "+%.2f %@", $0.fraction, $0.title) }.joined(separator: " · "))
                .font(.ui(13))
                .foregroundStyle(Palette.info)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(Palette.info.tint, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .help("Passing this refreshed its prerequisites by these fractions of a review. The engine currently trusts such implicit credit at κ = \(Format.percent(episode.fireTrust)).")
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Implicit refresh of prerequisites")
    }
}

// MARK: - Between questions

private struct PlacementDone: View {
    let result: PlacementResult
    let dismiss: () -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(
                result.known == 0
                    ? "Placement done. Everything here is new to you, so Meno starts from the beginning."
                    : "Placement done. Meno found \(result.known) of \(result.components) components you already know, and will check those rather than teach them."
            )
            .font(.ui(13))
            .foregroundStyle(Palette.info)
            .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button("Dismiss", systemImage: "xmark", action: dismiss)
                .labelStyle(.iconOnly)
                .buttonStyle(.plain)
                .foregroundStyle(Palette.info)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(Palette.info.tint, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

private struct Metric: View {
    let label: String
    let value: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(.ui(11.5)).foregroundStyle(Palette.muted)
            Text(value).font(.ui(18, weight: .semibold)).monospacedDigit()
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
    }
}

private struct SummaryCard: View {
    let model: AppModel
    let title: String
    let summary: SessionSummary
    /// A review due within minutes, which the app is waiting for.
    let waitingUntil: Int64?
    let now: Int64?
    let paused: Bool

    var body: some View {
        Card(padding: 20) {
            VStack(alignment: .leading, spacing: 16) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(title).font(.ui(18, weight: .semibold)).tracking(-0.2)
                    Text(subtitle).foregroundStyle(Palette.muted).fixedSize(horizontal: false, vertical: true)
                }
                HStack(spacing: 10) {
                    Metric(label: "Episodes closed", value: "\(summary.episodes)")
                    Metric(label: "Unassisted recall", value: summary.episodes == 0 ? "—" : "\(summary.recalled) of \(summary.episodes)")
                    Metric(label: "Mastered (Lvl \(summary.masteryLevel)+)", value: "\(summary.mastered) / \(summary.components)")
                }
                HStack(spacing: 8) {
                    if paused {
                        Button("Resume") { Task { await model.next() } }.buttonStyle(PrimaryButtonStyle())
                        Button("Open skill map") { model.tab = .map }.buttonStyle(SecondaryButtonStyle())
                    } else {
                        Button("Open skill map") { model.tab = .map }.buttonStyle(PrimaryButtonStyle())
                        if waitingUntil != nil {
                            Button("Check now") { Task { await model.next() } }.buttonStyle(SecondaryButtonStyle())
                        }
                    }
                }
            }
        }
    }

    private var subtitle: String {
        if paused {
            return "Nothing is lost by stopping here. Whatever was due is still due when you come back."
        }
        if let until = waitingUntil, let now {
            return "A review comes due in \(Format.span(ms: until - now)). Meno will ask it here when it does."
        }
        guard let next = summary.nextDueMs, let now else {
            return "Nothing is scheduled. Add more material, or come back later."
        }
        return "Nothing is due. The next review comes up in \(Format.span(ms: next - now))."
    }
}

private struct Waiting: View {
    let text: String

    var body: some View {
        HStack(spacing: 9) {
            ProgressView().controlSize(.small)
            Text(text).foregroundStyle(Palette.muted)
        }
        .frame(maxWidth: .infinity, minHeight: 160)
    }
}

private struct EmptyCourse: View {
    let model: AppModel

    var body: some View {
        Card(padding: 20) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Nothing to study yet").font(.ui(18, weight: .semibold))
                Text("Give Meno an article, a file of notes or a topic. It breaks the material into components, links what depends on what, and then asks you about each one until you can explain it unprompted.")
                    .foregroundStyle(Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
                Button("Add a course") { model.tab = .courses }
                    .buttonStyle(PrimaryButtonStyle())
                    .padding(.top, 4)
            }
        }
    }
}

/// A warning with, where it helps, the way to fix it.
struct ProblemRow: View {
    let model: AppModel
    let problem: AppModel.Problem
    var note: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                Text(problem.message).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                if let note { Text(note).opacity(0.85) }
            }
            .font(.ui(12.5))
            .foregroundStyle(Palette.warning)
            Spacer(minLength: 8)
            if problem.needsSettings {
                Button("Open Settings") { model.showSettings = true }
                    .buttonStyle(.plain)
                    .font(.ui(12.5, weight: .medium))
                    .foregroundStyle(Palette.warning)
                    .underline()
            }
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Palette.warning.tint, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

private struct StepFailure: View {
    let model: AppModel
    let problem: AppModel.Problem

    var body: some View {
        Card(padding: 20) {
            VStack(alignment: .leading, spacing: 10) {
                Text(problem.needsSettings ? "Meno needs a model to ask questions" : "The next question could not be written")
                    .font(.ui(18, weight: .semibold))
                Text(problem.message).foregroundStyle(Palette.muted).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                Text("Nothing was lost. Your progress so far is saved.").font(.ui(12.5)).foregroundStyle(Palette.muted)
                HStack(spacing: 8) {
                    if problem.needsSettings {
                        Button("Open Settings") { model.showSettings = true }.buttonStyle(PrimaryButtonStyle())
                        Button("Try again") { Task { await model.next() } }.buttonStyle(SecondaryButtonStyle())
                    } else {
                        Button("Try again") { Task { await model.next() } }.buttonStyle(PrimaryButtonStyle())
                    }
                    if model.working { ProgressView().controlSize(.small) }
                }
                .padding(.top, 4)
            }
        }
    }
}
