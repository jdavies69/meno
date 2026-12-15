import MenoEngine
import SwiftUI

/// Study opens straight into whatever is due. One question at a time, the
/// question itself the largest thing on screen.
struct StudyView: View {
    @Bindable var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 15) {
            if model.active?.exam == true {
                Text("Exam readiness · Get four new questions right in a row per concept. Retries and low-confidence picks don’t count.")
                    .font(.subheadline)
                if let correction = model.correction {
                    Text("Review: " + correction)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityLabel("Correction. " + correction)
                }
            }
            switch model.phase {
            case .synced:
                Button("Resume synced course") { Task { await model.next() } }
                    .buttonStyle(PrimaryButtonStyle())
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
        .background {
            let id = model.presentation, epoch = model.inputEpoch
            Group {
                Button("Cancel answer") { if id == model.presentation && epoch == model.inputEpoch { model.cancelAnswer() } }
                    .keyboardShortcut(".", modifiers: .command)
                    .disabled(!model.preparingAnswer && !model.canAnswer(id))
                Button("Pause study") {
                    Task { if epoch == model.inputEpoch && model.canAnswer(id) { await model.endSitting() } }
                }
                .keyboardShortcut("[", modifiers: .command)
                .disabled(!model.canAnswer(id))
                if case .paused = model.phase {
                    Button("Resume study") {
                        Task { if id == model.presentation && epoch == model.inputEpoch { await model.next() } }
                    }
                    .keyboardShortcut("]", modifiers: .command)
                }
            }
            .disabled(model.showSettings || model.tab != .study)
            .frame(width: 0, height: 0).clipped().accessibilityHidden(true)
        }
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
            Composer(model: model, id: model.presentation, epoch: model.inputEpoch, placement: false, options: probe.options).id(model.inputEpoch)
        case .placement(let probe, let number, let limit):
            ProbeHeader(probe: probe, placement: (number, limit))
            QuestionText(probe.question)
            Composer(model: model, id: model.presentation, epoch: model.inputEpoch, placement: true, options: probe.options).id(model.inputEpoch)
            Text("Placement finds what you already know so Meno can skip it. No marks are shown and nothing here counts against you.")
                .font(.ui(12.5))
                .foregroundStyle(Palette.muted)
            if let carried = model.active?.carried, carried > 0 {
                Text("It is starting from \(carried) \(carried == 1 ? "concept" : "concepts") you already understand from your other courses, and still checks.")
                    .font(.ui(12.5))
                    .foregroundStyle(Palette.muted)
            }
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
                Text(Format.percent(recall)).font(.mono(11)).foregroundStyle(Palette.muted).fixedSize().help("Your chance of recalling this right now")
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
                FlowRow(spacing: 6) { tags }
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
            Tag(text: "Follow-up \(probe.depth) of \(probe.maxDepth)", tone: .warning)
        }
        if probe.template {
            Tag(text: "Template question").help("None of the questions drafted for this passed Meno’s checks, so a standard one is used.")
        }
    }
}

private extension Font {
    // UIKit scales semantic text styles. AppKit needs an explicit size for
    // the hosted accessibility stress case.
    static func studyText(_ base: CGFloat, scaled: CGFloat, weight: Weight = .regular, size: DynamicTypeSize) -> Font {
        #if MENO_PAD_CHECK && os(macOS)
        if size.isAccessibilitySize { return .system(size: scaled, weight: weight) }
        #endif
        return .ui(base, weight: weight)
    }
}

private struct QuestionText: View {
    @Environment(\.dynamicTypeSize) private var typeSize
    let text: String

    init(_ text: String) {
        self.text = text
    }

    var body: some View {
        Text(text)
            .font(.studyText(20, scaled: 32, weight: .medium, size: typeSize))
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
    let id: UInt64
    let epoch: UInt64
    @Environment(\.padCompact) private var compact
    @Environment(\.dynamicTypeSize) private var typeSize
    private var current: Bool { model.inputEpoch == epoch && model.canAnswer(id) }
    let placement: Bool
    /// Answers to choose from. Empty when the answer is to be written.
    let options: [String]
    @FocusState private var focused: Bool

    private var choosing: Bool { !options.isEmpty }
    private var checkModifiers: EventModifiers {
        choosing || model.settings.returnChecksAnswer ? [] : .shift
    }
    private var empty: Bool {
        choosing ? model.picked == nil : model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if model.drafts.offer != nil {
                VStack(alignment:.leading,spacing:8) {
                    Label("Unsent answer on this device",systemImage:"square.and.pencil")
                        .font(.headline)
                    Text("Restore it to review before checking. Nothing has been submitted.")
                        .font(.subheadline).foregroundStyle(Palette.muted).fixedSize(horizontal:false,vertical:true)
                    HStack {
                        Button("Restore") { if current { model.restoreDraft(id) } }.buttonStyle(PrimaryButtonStyle())
                        Button("Discard") { if current { model.clearDraft(id) } }.buttonStyle(SecondaryButtonStyle())
                    }
                }.padding(14)
            } else {
                if choosing { choices } else { editor }
                if !empty && !model.demo {
                    HStack {
                        Label(model.drafts.saved ? "Saved locally · Unsent" : "Unsent",systemImage:"lock")
                            .font(.footnote).foregroundStyle(Palette.muted)
                        Spacer()
                        Button("Clear") { if current { model.clearDraft(id) } }.buttonStyle(SubtleButtonStyle())
                    }.padding(.horizontal,12)
                }
            }
            if let warning = model.drafts.warning {
                VStack(alignment:.leading,spacing:5) {
                    Text(warning).foregroundStyle(Palette.warning)
                    if !empty {
                        Button("Retry save") { if current { model.drafts.flush(retry:true) } }.buttonStyle(SecondaryButtonStyle())
                    } else {
                        Button("Clear local draft") { if current { model.clearDraft(id) } }
                    }
                }.padding(12)
            }
            if let problem = model.submitProblem {
                ProblemRow(model: model, problem: problem, note: "Your answer is still here. Try again when you are ready.")
                    .padding(.horizontal, 12)
                    .padding(.vertical, choosing ? 10 : 0)
                    .padding(.bottom, choosing ? 0 : 10)
            }
            if model.drafts.offer == nil {
                Rectangle().fill(Palette.hairline).frame(height: 1)
                footer
            }
        }
        .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous)
                .strokeBorder(focused && !choosing ? Palette.primary.opacity(0.55) : Palette.border, lineWidth: 1)
        )
        #if os(macOS) && !MENO_PAD_CHECK
        .onAppear { focused = true }
        #endif
    }

    /// The answers on offer, one to a row. A click or its number picks one;
    /// nothing is sent until Check.
    private var choices: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(options.enumerated()), id: \.offset) { index, option in
                let on = model.picked == UInt32(index)
                if index > 0 { Hairline() }
                Button {
                    guard current else { return }
                    model.picked = model.picked == UInt32(index) ? nil : UInt32(index)
                } label: {
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        Text("\(index + 1)")
                            .font(.mono(11, weight: .medium))
                            .foregroundStyle(on ? Color.white : Palette.muted)
                            .frame(width: 22, height: 22)
                            .background(on ? Palette.primary : Palette.secondary, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                        Text(option)
                            .font(.studyText(14, scaled: 24, size: typeSize))
                            .lineSpacing(3)
                            .multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 11)
                    .background(on ? Palette.primary.tint : .clear)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .keyboardShortcut(KeyEquivalent(Character("\(index + 1)")), modifiers: [])
                .privacySensitive()
                .accessibilityLabel("Answer \(index + 1): \(option)")
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .disabled(model.working)
        .clipShape(UnevenRoundedRectangle(topLeadingRadius: Metrics.radius, topTrailingRadius: Metrics.radius, style: .continuous))
    }

    /// A text editor that grows with what is typed: an invisible copy of the
    /// text sets the height, and the editor fills it.
    private var editor: some View {
        ZStack(alignment: .topLeading) {
            Text(model.draft.isEmpty ? " " : model.draft + " ")
                .font(.studyText(14, scaled: 24, size: typeSize))
                .lineSpacing(3)
                .padding(.horizontal, 5)
                .frame(maxWidth: .infinity, minHeight: 76, alignment: .topLeading)
                .hidden()
            TextEditor(text: Binding(get: { model.draft }, set: { value in
                if current && model.drafts.offer == nil { model.draft = value }
            }))
                .font(.studyText(14, scaled: 24, size: typeSize))
                .lineSpacing(3)
                .scrollContentBackground(.hidden)
                .scrollDisabled(true)
                .focused($focused)
                .onKeyPress(keys: [.return], phases: [.down, .repeat]) { press in
                    guard press.modifiers.intersection([.shift, .control, .option, .command]) == checkModifiers else {
                        return .ignored
                    }
                    if press.phase == .down { checkAnswer() }
                    return .handled
                }
                .disabled(model.working)
                .privacySensitive()
                .accessibilityLabel("Your answer")
            if model.draft.isEmpty {
                Text("Write your answer…")
                    .font(.studyText(14, scaled: 24, size: typeSize))
                    .foregroundStyle(Palette.faint)
                    .padding(.horizontal, 5)
                    .allowsHitTesting(false)
            }
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 12)
    }

    private var footer: some View {
        let layout = compact ? AnyLayout(VStackLayout(alignment: .center, spacing: 6)) : AnyLayout(HStackLayout(spacing: 8))
        return layout {
            if placement {
                Button("Skip placement") { Task { if current { await model.skipPlacement() } } }
                    .buttonStyle(SubtleButtonStyle())
                    .help("Treat everything as new and start learning")
            } else if model.settings.showConfidence {
                ConfidenceScale(value: $model.confidence)
            }
            if !compact { Spacer(minLength: 8) }
            let buttons = compact && typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 4)) : AnyLayout(HStackLayout(spacing: 8))
            buttons {
            Button("I don’t know") { Task { if current { await model.giveUp() } } }
                .buttonStyle(SubtleButtonStyle())
                .help(placement ? "Counts as not known yet" : "Show the source, then retest from another angle")
            Button(action: checkAnswer) {
                HStack(spacing: 7) {
                    if model.working {
                        ProgressView().controlSize(.small).tint(.white)
                        Text("Checking…")
                    } else {
                        Text("Check")
                        Text(checkModifiers.isEmpty ? "↵" : "⇧↵").font(.mono(11)).opacity(0.75)
                    }
                }
            }
            .buttonStyle(PrimaryButtonStyle())
            .keyboardShortcut(.return, modifiers: checkModifiers)
            .disabled(empty)
            }
        }
        .disabled(model.working)
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
    }

    private func checkAnswer() {
        guard !empty, !model.working else { return }
        let pick = model.picked, text = model.draft
        Task {
            guard current, pick == model.picked, text == model.draft else { return }
            if choosing { await model.choose() } else { await model.submit() }
        }
    }
}

/// Optional self-assessment. A low number softens the rating; a high one
/// never raises it. That rule is the engine's, and is only described here.
private struct ConfidenceScale: View {
    @Environment(\.padCompact) private var compact
    @Binding var value: UInt8?

    var body: some View {
        let layout = compact ? AnyLayout(VStackLayout(spacing: 5)) : AnyLayout(HStackLayout(spacing: 7))
        return layout {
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
                            .frame(width: Metrics.touchHeight(24), height: Metrics.touchHeight(24))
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

    /// Where in the source this is: "Part 2 of 14", or a range.
    static func citation(_ passages: [SourcePassage]) -> String? {
        guard let first = passages.first, first.chunks > 1 else { return nil }
        let parts = Set(passages.map(\.chunk)).sorted()
        let which = parts.count == 1 ? "\(first.chunk + 1)" : "\(parts.first! + 1)–\(parts.last! + 1)"
        return "Part \(which) of \(first.chunks)"
    }
}

struct LabelRow: View {
    let title: String
    var trailing: String?

    var body: some View {
        HStack {
            SectionLabel(text: title)
            Spacer()
            if let trailing { Text(trailing).font(.ui(11.5)).foregroundStyle(Palette.faint) }
        }
    }
}

/// The case a question asked to be worked, step by step, once it has been answered.
private struct WorkedSolution: View {
    let worked: WorkedView

    var body: some View {
        LabelRow(title: "Worked solution").padding(.top, 3)
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(worked.steps.enumerated()), id: \.offset) { index, step in
                HStack(alignment: .firstTextBaseline, spacing: 9) {
                    Text("\(index + 1)").font(.ui(13.5)).monospacedDigit().foregroundStyle(Palette.muted).frame(width: 17, alignment: .trailing)
                    Text(step).font(.ui(13.5)).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                }
                .accessibilityElement(children: .combine)
                .accessibilityLabel("Step \(index + 1). \(step)")
            }
            (Text("Result: ").fontWeight(.semibold) + Text(worked.result))
                .font(.ui(13.5))
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
                .padding(.leading, 26)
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
                LabelRow(title: "Source", trailing: SourceQuote.citation(tell.source))
                SourceQuote(passages: tell.source)
                AnotherWay(model: model, concept: tell.kc)

                LabelRow(title: "Key points").padding(.top, 3)
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(Array(tell.rubric.enumerated()), id: \.offset) { _, point in
                        RubricRow(mark: .neutral, text: point)
                    }
                }

                if let worked = model.worked { WorkedSolution(worked: worked) }

                if let triggered = tell.triggered {
                    Callout(tone: Palette.warning, lead: "Misconception:", text: triggered.belief)
                }
                ForEach(tell.watchFor.filter { $0 != tell.triggered }, id: \.id) { trap in
                    Callout(tone: Palette.warning, lead: "Common trap:", text: trap.belief)
                }

                HStack {
                    Spacer()
                    let id = model.presentation, epoch = model.inputEpoch
                    Button {
                        Task {
                            guard id == model.presentation, epoch == model.inputEpoch, !model.showSettings, model.tab == .study else { return }
                            await model.acknowledgeSource()
                        }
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
            .help("This sets when you’ll review the topic again.")
    }
}

private struct Evaluation: View {
    @Environment(\.padCompact) private var compact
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
                    if let verdict = episode.verdict {
                        Text(verdict.label)
                            .font(.ui(13, weight: .semibold))
                            .foregroundStyle(verdict == .pass ? Palette.success : Palette.warning)
                    }
                    Text(answer)
                        .font(.ui(13.5))
                        .italic()
                        .foregroundStyle(Palette.muted)
                        .lineLimit(compact ? nil : 6)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }

                LabelRow(title: "Lesson points covered", trailing: "\(episode.rubric.filter(\.hit).count) of \(episode.rubric.count)")
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(Array(episode.rubric.enumerated()), id: \.offset) { _, check in
                        RubricRow(mark: check.hit ? .hit : .miss, text: check.point ?? "A point you have not shown yet. It stays hidden until you reach it or see the source.")
                    }
                }

                if let worked = model.worked { WorkedSolution(worked: worked) }

                if let misconception = episode.misconception {
                    Callout(
                        tone: Palette.warning,
                        lead: "Misconception:",
                        text: misconception.belief + (episode.prerequisiteChecks.isEmpty ? "" : " Meno will check \(episode.prerequisiteChecks.formatted(.list(type: .and))) next.")
                    )
                } else if !episode.prerequisiteChecks.isEmpty {
                    Callout(tone: Palette.warning, lead: "Prerequisite check next:", text: episode.prerequisiteChecks.formatted(.list(type: .and)) + ".")
                }

                if !episode.credited.isEmpty { credit }

                if episode.canDispute || model.secondMarking != nil {
                    SecondMarkingRow(model: model, open: episode.canDispute && model.secondMarking == nil)
                }

                if !episode.source.isEmpty {
                    LabelRow(title: "Source", trailing: SourceQuote.citation(episode.source)).padding(.top, 3)
                    SourceQuote(passages: episode.source)
                    if episode.canExplain { AnotherWay(model: model, concept: episode.kc) }
                }

                let actions = compact ? AnyLayout(VStackLayout(spacing: 8)) : AnyLayout(HStackLayout(spacing: 8))
                actions {
                    Button("Show in skill map") {
                        model.selected = episode.kc.id
                        model.tab = .map
                    }
                    .buttonStyle(SubtleButtonStyle())
                    if !compact { Spacer() }
                    let id = model.presentation, epoch = model.inputEpoch
                    Button {
                        Task {
                            guard model.presentation == id, model.inputEpoch == epoch, model.tab == .study, !model.showSettings else { return }
                            await model.next()
                        }
                    } label: {
                        HStack(spacing: 7) {
                            if model.working { ProgressView().controlSize(.small).tint(.white) }
                            Text("Next question")
                        }
                    }
                    .buttonStyle(PrimaryButtonStyle())
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(model.working || model.disputing)
                }
                .padding(.top, 2)
            }
        }
    }

    private var header: some View {
        let layout = compact ? AnyLayout(VStackLayout(alignment: .leading, spacing: 6)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 10))
        return layout {
            RatingPill(rating: episode.rating)
            Text(delta).font(.ui(13.5, weight: .medium))
            if !compact { Spacer(minLength: 8) }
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

    /// Passing this drew on its prerequisites, which the engine counts as
    /// part of a review of each.
    private var credit: some View {
        Text("This also counted as some practice for \(episode.credited.map(\.title).formatted(.list(type: .and))).")
            .font(.ui(13))
            .foregroundStyle(Palette.info)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 12)
            .padding(.vertical, 9)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.info.tint, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .help("Answering this used what they teach, so their next reviews move back a little.")
    }
}

/// A way to have an answer marked a second time when the first marking looks
/// wrong. The second marking decides; nothing is changed by asking.
private struct SecondMarkingRow: View {
    let model: AppModel
    /// A second marking can still be asked for.
    let open: Bool
    @State private var asking = false
    @State private var reason = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            if model.disputing {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Marking your answer again…").font(.ui(12.5)).foregroundStyle(Palette.muted)
                }
            } else if model.secondMarking == .changed {
                Callout(tone: Palette.success, lead: "Marked again:", text: "your answer does cover it. The grade and the next review above have been updated.")
            } else if model.secondMarking == .unchanged {
                Text("Marked again, with the same result. The grade stands.")
                    .font(.ui(12.5))
                    .foregroundStyle(Palette.muted)
            } else if open {
                if asking {
                    HStack(spacing: 8) {
                        TextField("What did the marking miss? (optional)", text: $reason)
                            .textFieldStyle(.plain)
                            .font(.ui(13))
                            .padding(.horizontal, 10)
                            .frame(height: 30)
                            .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                            .onSubmit(send)
                        Button("Mark again", action: send).buttonStyle(SecondaryButtonStyle())
                        Button("Cancel") { asking = false }.buttonStyle(SubtleButtonStyle())
                    }
                } else {
                    HStack(spacing: 4) {
                        Text("Think this was marked wrong?").font(.ui(12.5)).foregroundStyle(Palette.muted)
                        Button("Ask for a second marking") { asking = true }
                            .buttonStyle(SubtleButtonStyle())
                            .help("Your answer is marked again from scratch against the same source. If it passes, the grade is corrected.")
                    }
                }
                if let problem = model.disputeProblem {
                    ProblemRow(model: model, problem: problem, note: "Your grade has not changed.")
                }
            }
        }
    }

    private func send() {
        asking = false
        Task { await model.dispute(reason: reason) }
    }
}

/// The source put another way, for when the passage itself does not land.
/// The passage stays above it and stays what the questions rest on.
private struct AnotherWay: View {
    let model: AppModel
    let concept: KcBrief
    private var kc: UInt32 { concept.id }
    @State private var question = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            FlowRow(spacing: 4) {
                Text("Not clear?").font(.ui(12.5)).foregroundStyle(Palette.muted)
                ask("Explain with an analogy", .analogy)
                ask("Show a worked example", .workedExample)
                #if os(macOS) && !MENO_PAD_CHECK
                if let course = model.active {
                    VideoExplanationButton(model: model, course: course, concept: concept)
                }
                #endif
                if model.explaining != nil { ProgressView().controlSize(.small).padding(.leading, 4) }
            }
            if let shown = model.explanation, shown.kc == kc {
                VStack(alignment: .leading, spacing: 8) {
                    LabelRow(title: shown.style == .analogy ? "An analogy" : "A worked example", trailing: "AI-written, from the source above")
                    Text(shown.view.text)
                        .font(.ui(13.5))
                        .lineSpacing(3.5)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                    ForEach(Array(shown.view.grounding.enumerated()), id: \.offset) { _, quote in
                        (Text("Rests on: ").foregroundColor(Palette.muted) + Text("“\(quote)”").italic())
                            .font(.system(size: 12.5, design: .serif))
                            .foregroundStyle(Palette.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            }
            if let problem = model.explainProblem {
                ProblemRow(model: model, problem: problem)
            }
            HStack(spacing: 8) {
                TextField("Ask a question about this…", text: $question)
                    .textFieldStyle(.roundedBorder)
                    .font(.ui(13))
                    .onSubmit(send)
                    .accessibilityLabel("Ask a question about this source")
                if model.asking { ProgressView().controlSize(.small) }
                Button("Ask", action: send)
                    .buttonStyle(SubtleButtonStyle())
                    .disabled(model.asking || question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || question.count > 500)
            }
            if let asked = model.asked, asked.kc == kc {
                VStack(alignment: .leading, spacing: 8) {
                    switch asked.result {
                    case .answered(let answer):
                        LabelRow(title: asked.question, trailing: "AI-written, from the source above")
                        Text(answer.text)
                            .font(.ui(13.5))
                            .lineSpacing(3.5)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                        ForEach(Array(answer.grounding.enumerated()), id: \.offset) { _, quote in
                            (Text("Rests on: ").foregroundColor(Palette.muted) + Text("“\(quote)”").italic())
                                .font(.system(size: 12.5, design: .serif))
                                .foregroundStyle(Palette.muted)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    case .notInSource:
                        LabelRow(title: asked.question)
                        Text("The source above does not answer that, so Meno has not made up an answer. To learn more about it, use Add to this course.")
                            .font(.ui(13.5))
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            }
            if let problem = model.askProblem {
                ProblemRow(model: model, problem: problem)
            }
        }
    }

    private func send() {
        let text = question
        Task {
            if await model.ask(kc, question: text) { question = "" }
        }
    }

    private func ask(_ title: String, _ style: ExplainStyle) -> some View {
        Button(title) { Task { await model.explain(kc, style: style) } }
            .buttonStyle(SubtleButtonStyle())
            .disabled(model.explaining != nil)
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
                    : "Placement done. Meno found \(result.known) of \(result.components) concepts you already know, and will check those rather than teach them."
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
                Hairline()
                StatColumns(
                    stats: [
                        Stat(label: "Concepts covered", value: "\(summary.episodes)"),
                        Stat(label: "Recalled without help", value: summary.episodes == 0 ? "—" : "\(summary.recalled) of \(summary.episodes)"),
                        Stat(label: "Mastered", value: "\(summary.mastered) of \(summary.components)", help: "Concepts at level \(summary.masteryLevel) or above"),
                    ],
                    valueSize: 18
                )
                Hairline()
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
                Text("Give Meno an article, a file of notes or a topic. It breaks the material into concepts, links what depends on what, and then asks you about each one until you can explain it unprompted.")
                    .foregroundStyle(Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    if !model.demo, model.modelStatus?.ready == false {
                        Button("Connect AI") { model.showSettings = true }.buttonStyle(PrimaryButtonStyle())
                        Button("Add a course") { model.tab = .courses }.buttonStyle(SecondaryButtonStyle())
                    } else {
                        Button("Add a course") { model.tab = .courses }.buttonStyle(PrimaryButtonStyle())
                    }
                }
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
