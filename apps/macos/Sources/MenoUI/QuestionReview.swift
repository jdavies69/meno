import SwiftUI
import MenoEngine

/// Short-lived source review. Only the chosen excerpts and their final
/// questions cross the save boundary. Never generate a topic from a short key.
@MainActor @Observable
final class QuestionReview {
    let packetID: UUID?
    let names: [String]
    let originals: [NoteQuestion]
    private(set) var rows: [NoteQuestion]
    private(set) var included = Set<Int>()
    private(set) var issues: [String]
    private(set) var revision = UUID()
    private(set) var editing: Int?
    var question = ""
    var answer = ""
    var filter = 0
    var problem: String?
    var blocked: Int?

    init(sections: [(String,String)], packetID: UUID?) throws {
        var names = [String](), rows = [NoteQuestion]()
        for (name,text) in sections {
            let items = try suggestQuestions(text:text)
            rows += items
            names += Array(repeating:name,count:items.count)
        }
        guard !rows.isEmpty, rows.count <= 48 else {
            throw AppReviewError()
        }
        self.names = names
        self.packetID = packetID
        self.originals = rows
        self.rows = rows
        issues = questionIssues(rows:rows)
    }

    struct AppReviewError: LocalizedError {
        var errorDescription: String? { "Choose between 1 and 48 passages. Split longer notes into smaller packets." }
    }

    var chosen: [NoteQuestion] { included.sorted().map { rows[$0] } }
    var origin: String {
        var seen = Set<String>()
        return included.sorted().map { names[$0] }.filter { seen.insert($0).inserted }.joined(separator:", ")
    }
    var flagged: [Int] { rows.indices.filter { !issues[$0].isEmpty && !included.contains($0) } }
    var visible: [Int] { filter == 2 ? included.sorted() : filter == 1 ? flagged : Array(rows.indices) }
    func edit(_ index: Int) {
        revision = UUID()
        editing = index
        question = rows[index].question
        answer = rows[index].answer
        problem = nil
        blocked = nil
    }

    func cancelEdit() {
        revision = UUID()
        editing = nil
        problem = nil
        blocked = nil
        question = ""
        answer = ""
    }

    func use(_ i: Int) {
        guard editing == nil || editing == i else { return }
        let candidate = editing == nil ? rows[i] : NoteQuestion(excerpt:originals[i].excerpt,
            question:question.trimmingCharacters(in:.whitespacesAndNewlines),
            answer:answer.trimmingCharacters(in:.whitespacesAndNewlines))
        let others = included.sorted().filter { $0 != i }.map { rows[$0] }
        let checks = questionIssues(rows:others + [candidate])
        guard checks.allSatisfy(\.isEmpty) else {
            blocked = i
            problem = checks.last?.isEmpty == false ? checks.last : "Remove the conflicting selection first."
            return
        }
        rows[i] = candidate
        included.insert(i)
        issues = questionIssues(rows:rows)
        cancelEdit()
    }

    func remove(_ i: Int) {
        included.remove(i)
        revision = UUID()
        problem = nil
        blocked = nil
    }
}

struct QuestionReviewView: View {
    @Bindable var model: AppModel
    @Bindable var review: QuestionReview
    @Environment(\.padCompact) private var compact

    var body: some View {
        VStack(alignment:.leading,spacing:14) {
            if let i = review.editing {
                editor(i)
            } else {
                HStack {
                    Text("Review questions").font(.title2.bold())
                    Spacer()
                    Button("Back") { model.questionReview = nil }.buttonStyle(SubtleButtonStyle())
                }
                Text("Choose what to study. Only selected passages and your final questions and answers are saved. They can sync with this course.")
                    .font(.subheadline).foregroundStyle(Palette.muted)
                Text("Written practice · Match the saved wording, case and units. Other wording stays ungraded.")
                    .font(.subheadline)
                Picker("Show passages",selection:$review.filter) {
                    Text("All \(review.rows.count)").tag(0)
                    Text("Check \(review.flagged.count)").tag(1)
                    Text("Chosen \(review.included.count)").tag(2)
                }.pickerStyle(.segmented).labelsHidden()
                if !review.included.isEmpty {
                    let token = review.revision, epoch = model.inputEpoch
                    Button("Create course · \(review.included.count) selected") {
                        Task { if model.inputEpoch == epoch { await model.createReviewed(token) } }
                    }.buttonStyle(PrimaryButtonStyle()).keyboardShortcut(.return,modifiers:.command)
                        .disabled(!model.canReviewQuestions || model.working)
                }
                if !model.settings.offlineNotes { Text("Switch back to offline notes before creating this course.").foregroundStyle(Palette.warning) }
                if review.blocked == nil, let message = review.problem { Text(message).foregroundStyle(Palette.warning) }
                if review.visible.isEmpty { Text(review.filter == 2 ? "Choose a question under All." : "No other passages need checking.") }
                ForEach(review.visible,id:\.self) { i in row(i) }
            }
        }
        .frame(maxWidth:.infinity,alignment:.leading)
        .fixedSize(horizontal:false,vertical:true)
        .disabled(model.submittingSource || model.building)
        .privacySensitive()
    }

    private func row(_ i:Int) -> some View {
        let item = review.rows[i], chosen = review.included.contains(i)
        let issue = review.issues[i]
        let editable = !questionIssues(rows:[item])[0].isEmpty
        return Card(padding:14) {
            VStack(alignment:.leading,spacing:9) {
                HStack {
                    Text("\(i+1) · \(review.names[i])").font(.caption).foregroundStyle(Palette.muted)
                    Spacer()
                    if chosen { Label("Included",systemImage:"checkmark.circle.fill").font(.caption.bold()).foregroundStyle(Palette.success) }
                }
                if review.blocked == i, let problem = review.problem {
                    Text(problem + " Remove the other choice first.").font(.subheadline).foregroundStyle(Palette.warning)
                } else if chosen && issue.hasPrefix("Conflict") {
                    Text("You chose this answer. The other version stays out.").font(.subheadline).foregroundStyle(Palette.muted)
                } else if !issue.isEmpty && !chosen {
                    Text(issue).font(.subheadline).foregroundStyle(Palette.warning)
                }
                if !item.question.isEmpty { Text(verbatim:item.question).font(.headline) }
                if !item.answer.isEmpty { Text(verbatim:"Answer · " + item.answer) }
                if editable || item != review.originals[i] {
                    Text(verbatim:"Original · " + item.excerpt).font(.subheadline).foregroundStyle(Palette.muted)
                } else {
                    DisclosureGroup("Original passage") { Text(verbatim:item.excerpt).frame(maxWidth:.infinity,alignment:.leading) }.font(.subheadline)
                }
                if item != review.originals[i] { Text("Your edit").font(.caption.bold()).foregroundStyle(Palette.primary) }
                let layout = compact && editable ? AnyLayout(VStackLayout(alignment:.leading)) : AnyLayout(HStackLayout(spacing:8))
                layout {
                    if chosen {
                        Button("Remove") { review.remove(i) }.buttonStyle(SecondaryButtonStyle())
                    } else if !editable {
                        Button(issue.hasPrefix("Conflict") ? "Use this answer" : "Use") { review.use(i) }.buttonStyle(SecondaryButtonStyle())
                    }
                    Button(editable ? "Write a question" : "Edit") { review.edit(i) }.buttonStyle(SubtleButtonStyle())
                }
            }.frame(maxWidth:.infinity,alignment:.leading).fixedSize(horizontal:false,vertical:true)
        }
    }

    private func editor(_ i:Int) -> some View {
        VStack(alignment:.leading,spacing:14) {
            Text("Your question").font(.title2.bold())
            Card(padding:14) {
                VStack(alignment:.leading,spacing:7) {
                    Text("Original · \(review.names[i])").font(.caption.bold()).foregroundStyle(Palette.muted)
                    Text(verbatim:review.originals[i].excerpt)
                }.frame(maxWidth:.infinity,alignment:.leading)
            }
            Text("Question").font(.headline)
            TextField("Name the subject",text:$review.question,axis:.vertical)
                .padding(12).background(Palette.card,in:RoundedRectangle(cornerRadius:10)).textFieldStyle(.plain)
                .overlay(RoundedRectangle(cornerRadius:10).stroke(Palette.border,lineWidth:1))
                .accessibilityLabel("Question")
            Text("Accepted answer").font(.headline)
            TextField("One exact answer",text:$review.answer,axis:.vertical)
                .padding(12).background(Palette.card,in:RoundedRectangle(cornerRadius:10)).textFieldStyle(.plain)
                .overlay(RoundedRectangle(cornerRadius:10).stroke(Palette.border,lineWidth:1))
                .accessibilityLabel("Accepted answer")
            Text("Check the fact and its units yourself. Meno keeps the original alongside your edit and checks only this wording.")
                .font(.subheadline).foregroundStyle(Palette.muted)
            if let message = review.problem { Text(message).foregroundStyle(Palette.warning) }
            HStack {
                Button("Use question") { review.use(i) }.buttonStyle(PrimaryButtonStyle())
                Button("Cancel") { review.cancelEdit() }.buttonStyle(SubtleButtonStyle())
            }
        }.frame(maxWidth:.infinity,alignment:.leading)
    }
}
