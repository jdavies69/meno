//! What crosses to the host: plain records that say what to show. Every
//! number here was computed by the engine; the host formats and lays out.

use meno_core::evidence::Verdict as CoreVerdict;
use meno_core::state::Mode;
use meno_core::{Engine as CoreEngine, Kc, State, Ts};
use meno_engine::controller::{Closed, Summary};
use meno_engine::guards;
use meno_engine::reports;
use meno_engine::store::{Course, KcContent};

// ------------------------------------------------------------------ enums

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Provenance {
    /// A source the learner supplied.
    Source,
    /// No source was given, so a model wrote one.
    ModelGenerated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum KcKind {
    Fact,
    Procedure,
    MentalModel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Purpose {
    Placement,
    Introduce,
    Review,
    Remediate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ProbeKind {
    Predict,
    ExplainWhy,
    DebugFlaw,
    EdgeCase,
    DevilsAdvocate,
    Connect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Verdict {
    Pass,
    /// Partial or incomplete; nothing wrong was said.
    Vague,
    Wrong,
    GaveUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Rating {
    Again,
    Hard,
    Good,
    Easy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NodeStatus {
    /// Not started.
    New,
    /// Placement concluded it is known; not yet tested directly.
    Inferred,
    /// Predicted recall has fallen to the target.
    Due,
    /// At the mastery level and not due.
    Mastered,
    /// Started, below mastery, not due.
    Learning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TellReason {
    /// New material that placement found the learner does not have.
    Introduction,
    GaveUp,
    /// The narrower questions ran out without a pass.
    Missed,
}

impl From<meno_core::Purpose> for Purpose {
    fn from(p: meno_core::Purpose) -> Self {
        match p {
            meno_core::Purpose::Placement => Self::Placement,
            meno_core::Purpose::Introduce => Self::Introduce,
            meno_core::Purpose::Review => Self::Review,
            meno_core::Purpose::Remediate => Self::Remediate,
        }
    }
}

impl From<meno_core::ProbeKind> for ProbeKind {
    fn from(k: meno_core::ProbeKind) -> Self {
        match k {
            meno_core::ProbeKind::Predict => Self::Predict,
            meno_core::ProbeKind::ExplainWhy => Self::ExplainWhy,
            meno_core::ProbeKind::DebugFlaw => Self::DebugFlaw,
            meno_core::ProbeKind::EdgeCase => Self::EdgeCase,
            meno_core::ProbeKind::DevilsAdvocate => Self::DevilsAdvocate,
            meno_core::ProbeKind::Connect => Self::Connect,
        }
    }
}

impl From<CoreVerdict> for Verdict {
    fn from(v: CoreVerdict) -> Self {
        match v {
            CoreVerdict::Pass => Self::Pass,
            CoreVerdict::Vague => Self::Vague,
            CoreVerdict::Wrong => Self::Wrong,
        }
    }
}

impl From<meno_core::Rating> for Rating {
    fn from(r: meno_core::Rating) -> Self {
        match r {
            meno_core::Rating::Again => Self::Again,
            meno_core::Rating::Hard => Self::Hard,
            meno_core::Rating::Good => Self::Good,
            meno_core::Rating::Easy => Self::Easy,
        }
    }
}

// ---------------------------------------------------------------- records

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CourseSummary {
    pub id: i64,
    pub title: String,
    /// The URL, file path or topic the course was built from.
    pub origin: String,
    pub provenance: Provenance,
    pub chunks: u32,
    pub components: u32,
    /// Components at the mastery level or above.
    pub mastered: u32,
    pub mastery_level: u8,
    /// Reviews due now.
    pub due: u32,
    /// Unstarted components whose prerequisites are in place.
    pub ready_new: u32,
    /// Unstarted components in all.
    pub unstarted: u32,
    /// Placement has not finished.
    pub placement: bool,
    /// At least one episode has closed.
    pub started: bool,
    pub next_due_ms: Option<i64>,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct KcBrief {
    pub id: u32,
    pub slug: String,
    /// The slug in reading form.
    pub title: String,
    pub statement: String,
    pub kind: KcKind,
    /// 0 unaware … 5 can teach.
    pub level: u8,
    pub level_label: String,
    /// Predicted recall now. `None` before the first review.
    pub recall: Option<f64>,
    pub inferred: bool,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SourceSegment {
    pub text: String,
    /// These words are what a rubric point rests on.
    pub evidence: bool,
}

/// Verbatim source text: whole sentences around what a component cites.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SourcePassage {
    /// Which chunk of the source, from 0.
    pub chunk: u32,
    pub chunks: u32,
    pub segments: Vec<SourceSegment>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct MisconceptionView {
    pub id: String,
    pub belief: String,
}

/// An earlier exchange in the episode now open.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct Turn {
    pub question: String,
    pub answer: String,
    pub verdict: Verdict,
    /// Rubric points the answer showed, out of `points`.
    pub hits: u32,
    pub points: u32,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionProgress {
    /// Episodes closed in this sitting, oldest first: was it recalled?
    pub outcomes: Vec<bool>,
    pub due: u32,
    pub ready_new: u32,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ProbeView {
    pub kc: KcBrief,
    pub purpose: Purpose,
    pub kind: ProbeKind,
    /// 0 for the first question of an episode.
    pub depth: u8,
    /// Narrower questions allowed before the source is shown.
    pub max_depth: u8,
    /// The source has been shown; this checks it was taken in.
    pub retest: bool,
    pub question: String,
    /// A fixed template, used because every model draft was rejected.
    pub template: bool,
    pub turns: Vec<Turn>,
    pub progress: SessionProgress,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TellView {
    pub kc: KcBrief,
    pub reason: TellReason,
    pub source: Vec<SourcePassage>,
    /// What a complete answer covers.
    pub rubric: Vec<String>,
    /// The belief the learner's last answer showed, if it showed one.
    pub triggered: Option<MisconceptionView>,
    /// Beliefs this learner has shown before.
    pub watch_for: Vec<MisconceptionView>,
    pub turns: Vec<Turn>,
    pub progress: SessionProgress,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionSummary {
    pub questions: u32,
    pub episodes: u32,
    /// Episodes closed in this sitting that were recalled without the source.
    pub recalled: u32,
    pub mastered: u32,
    pub components: u32,
    pub mastery_level: u8,
    pub next_due_ms: Option<i64>,
    /// Questions for which a model draft was rejected by the checks.
    pub rejected_probes: u32,
    /// Grades cut down because the grader claimed more than it could quote.
    pub overclaims: u32,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct IdleView {
    pub now_ms: i64,
    /// When the next question can be asked. `None`: nothing is scheduled.
    pub until_ms: Option<i64>,
    /// That is soon enough to wait for in this sitting.
    pub short_wait: bool,
    pub summary: SessionSummary,
    pub progress: SessionProgress,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum StudyStep {
    Probe { probe: ProbeView },
    /// A placement question: no feedback, no reveal, and it can be skipped.
    /// `number` counts from 1; placement asks at most `limit` questions.
    Placement { probe: ProbeView, number: u32, limit: u32 },
    Tell { tell: TellView },
    Idle { idle: IdleView },
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct AttemptView {
    pub verdict: Verdict,
    pub hits: u32,
    pub points: u32,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct RubricCheck {
    /// Withheld while showing it would give the answer away.
    pub point: Option<String>,
    pub hit: bool,
}

/// A prerequisite that received a fraction of a repetition.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct FireCredit {
    pub kc: u32,
    pub title: String,
    pub fraction: f32,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ClosedEpisode {
    /// The component as it stands after the episode.
    pub kc: KcBrief,
    pub purpose: Purpose,
    pub rating: Rating,
    pub recalled: bool,
    pub told: bool,
    pub level_before: u8,
    pub level_after: u8,
    pub now_ms: i64,
    pub next_due_ms: Option<i64>,
    /// The question the episode closed on.
    pub question: String,
    /// The last answer given, if there was one.
    pub answer: Option<String>,
    pub rubric: Vec<RubricCheck>,
    pub misconception: Option<MisconceptionView>,
    /// Prerequisites the engine will check next because of this result.
    pub prerequisite_checks: Vec<String>,
    pub credited: Vec<FireCredit>,
    /// How far the engine trusts that implicit credit is real, 0 to 1.
    pub fire_trust: f64,
    /// Empty unless the episode was recalled without a reveal: only then can
    /// the source no longer give anything away.
    pub source: Vec<SourcePassage>,
    pub turns: Vec<Turn>,
    pub progress: SessionProgress,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PlacementResult {
    /// Components placement found the learner already has.
    pub known: u32,
    pub components: u32,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum SubmitOutcome {
    Closed { episode: ClosedEpisode },
    /// The episode goes on, or placement moved to its next question.
    Next { step: StudyStep },
    /// The answer was recorded, but the next step needs the model and it
    /// could not be reached. Ask for the next step again.
    NextFailed { message: String },
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SubmitResult {
    /// `None` in placement, which gives no feedback.
    pub attempt: Option<AttemptView>,
    /// Set by the answer that settles placement.
    pub placement: Option<PlacementResult>,
    pub outcome: SubmitOutcome,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct Gates {
    /// A pass on the first attempt, not soon after a reveal.
    pub unprompted: bool,
    pub edge_case: bool,
    pub explain_why: bool,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct KcNode {
    pub kc: KcBrief,
    pub status: NodeStatus,
    /// Placement's posterior that the component is known.
    pub belief: Option<f32>,
    pub stability_days: Option<f32>,
    pub due_ms: Option<i64>,
    pub gates: Gates,
    pub lapses: u32,
    /// Longest chain of prerequisites beneath it; roots are 0.
    pub layer: u32,
    /// Position in prerequisite-first order.
    pub order: u32,
    pub can_practise: bool,
    /// Why not, when it cannot.
    pub practise_blocked: Option<String>,
    pub source: Vec<SourcePassage>,
    /// Not studied yet: showing the source would spoil the first recall.
    pub source_locked: bool,
    pub misconceptions: Vec<MisconceptionView>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct KcEdge {
    pub prereq: u32,
    pub dependent: u32,
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SkillMap {
    pub course: CourseSummary,
    /// In prerequisite-first order.
    pub nodes: Vec<KcNode>,
    pub edges: Vec<KcEdge>,
    /// `None` until some prerequisite has received implicit credit.
    pub fire_trust: Option<f64>,
    /// Log loss of the engine's predictions. `None` until one can be scored.
    pub log_loss: Option<f64>,
    pub scored: u32,
    pub target_recall: f32,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CalibrationBin {
    pub lo: f64,
    pub hi: f64,
    pub n: u32,
    pub mean_predicted: f64,
    pub observed: f64,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct CalibrationView {
    pub episodes: u32,
    /// Episodes that carried a prediction. The fields below are `None` when this is 0.
    pub scored: u32,
    pub mean_predicted: Option<f64>,
    pub observed: Option<f64>,
    pub log_loss: Option<f64>,
    /// Log loss of always predicting the observed rate.
    pub baseline_log_loss: Option<f64>,
    pub rmse_bins: Option<f64>,
    pub bins: Vec<CalibrationBin>,
    pub fsrs_items: u32,
    pub fsrs_log_loss: Option<f32>,
    pub fsrs_rmse_bins: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OptimiseOutcome {
    /// Too little history to fit; nothing was changed.
    TooFew,
    /// The fit predicted no better; nothing was changed.
    NoBetter,
    /// New parameters were recorded in the event log.
    Applied,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct OptimiseView {
    pub outcome: OptimiseOutcome,
    pub items: u32,
    pub needed: u32,
    pub log_loss_before: Option<f32>,
    pub log_loss_after: Option<f32>,
    pub rmse_bins_before: Option<f32>,
    pub rmse_bins_after: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ReplayView {
    pub events: u32,
    pub reviews: u32,
}

// --------------------------------------------------------------- builders

pub const LEVEL_LABELS: [&str; 6] = ["Unaware", "Heard of it", "Can follow", "With help", "Independent", "Can teach"];

/// A course with the learner's state replayed, at one moment.
pub struct Scene<'a> {
    pub course: &'a Course,
    pub engine: &'a CoreEngine,
    pub state: &'a State,
    pub now: Ts,
}

fn reading_form(slug: &str) -> String {
    let s = slug.replace('-', " ");
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => s,
    }
}

fn kind(name: &str) -> KcKind {
    match name {
        "procedure" => KcKind::Procedure,
        "mental_model" => KcKind::MentalModel,
        _ => KcKind::Fact,
    }
}

/// Widen a byte range of `text` to whole sentences. A sentence ends after
/// `.`, `!` or `?` followed by white space, or at a blank line.
fn sentence_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    // Where the sentence ending at this character stops, if one does.
    let stop = |i: usize, c: char| -> Option<usize> {
        let after = i + c.len_utf8();
        let rest = &text[after..];
        if matches!(c, '.' | '!' | '?') && rest.chars().next().is_none_or(char::is_whitespace) {
            Some(after)
        } else if c == '\n' && rest.starts_with('\n') {
            Some(i)
        } else {
            None
        }
    };
    let from = text[..start].char_indices().rev().find(|&(i, c)| stop(i, c).is_some()).map_or(0, |(i, c)| i + c.len_utf8());
    let from = start - text[from..start].trim_start().len();
    // The range may itself end with the full stop, so look from its last character.
    let last = text[..end].char_indices().next_back().map_or(end, |(i, _)| i).max(start);
    let to = text[last..].char_indices().find_map(|(i, c)| stop(last + i, c)).unwrap_or(text.len());
    (from, to.max(end))
}

/// The sentences of the source a component cites, with the words each rubric
/// point rests on marked.
pub fn passages(kc: &KcContent, course: &Course) -> Vec<SourcePassage> {
    let chunks = &course.content.chunks;
    let mut out = Vec::new();
    for (c, chunk) in chunks.iter().enumerate() {
        let text = chunk.text.as_str();
        let evidence: Vec<(usize, usize)> = kc.rubric.iter().filter(|r| r.chunk == c).filter_map(|r| guards::locate(text, &r.quote)).collect();
        let cited = kc.anchors.iter().filter(|a| a.chunk == c && a.end <= text.len() && text.is_char_boundary(a.start) && text.is_char_boundary(a.end)).map(|a| (a.start, a.end));
        let mut spans: Vec<(usize, usize)> = cited.chain(evidence.iter().copied()).map(|(s, e)| sentence_bounds(text, s, e)).collect();
        spans.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (s, e) in spans {
            match merged.last_mut() {
                Some(last) if s <= last.1 || text[last.1..s].trim().is_empty() => last.1 = last.1.max(e),
                _ => merged.push((s, e)),
            }
        }
        for (s, e) in merged {
            let mut marks: Vec<(usize, usize)> = evidence.iter().filter(|m| m.0 >= s && m.1 <= e).copied().collect();
            marks.sort_unstable();
            let mut segments = Vec::new();
            let mut at = s;
            for (ms, me) in marks {
                if ms < at {
                    continue;
                }
                if ms > at {
                    segments.push(SourceSegment { text: text[at..ms].to_string(), evidence: false });
                }
                segments.push(SourceSegment { text: text[ms..me].to_string(), evidence: true });
                at = me;
            }
            if at < e {
                segments.push(SourceSegment { text: text[at..e].to_string(), evidence: false });
            }
            out.push(SourcePassage { chunk: c as u32, chunks: chunks.len() as u32, segments });
        }
    }
    out
}

impl Scene<'_> {
    pub fn brief(&self, kc: Kc) -> KcBrief {
        let content = &self.course.content.kcs[kc];
        let st = &self.state.kcs[kc];
        KcBrief {
            id: kc as u32,
            slug: content.slug.clone(),
            title: reading_form(&content.slug),
            statement: content.statement.clone(),
            kind: kind(&content.kind),
            level: st.level,
            level_label: LEVEL_LABELS[usize::from(st.level.min(5))].to_string(),
            recall: self.state.retrievability(kc, self.now),
            inferred: st.inferred,
        }
    }

    pub fn title(&self, kc: Kc) -> String {
        reading_form(&self.course.content.kcs[kc].slug)
    }

    pub fn misconception(&self, kc: Kc, index: u16) -> Option<MisconceptionView> {
        let m = self.course.content.kcs[kc].misconceptions.get(usize::from(index))?;
        Some(MisconceptionView { id: m.id.clone(), belief: m.belief.clone() })
    }

    pub fn shown_misconceptions(&self, kc: Kc) -> Vec<MisconceptionView> {
        self.state.kcs[kc].misconceptions.iter().filter_map(|&m| self.misconception(kc, m)).collect()
    }

    fn due(&self, kc: Kc) -> bool {
        self.state.retrievability(kc, self.now).is_some_and(|r| r <= f64::from(self.engine.cfg.target_r))
    }

    /// Reviews due now, and unstarted components that could be introduced now.
    pub fn queue(&self) -> (u32, u32) {
        let n = self.state.kcs.len();
        let due = (0..n).filter(|&k| self.due(k)).count();
        let fresh = (0..n).filter(|&k| self.state.kcs[k].mem.is_none() && self.engine.ready(self.state, k)).count();
        (due as u32, fresh as u32)
    }

    pub fn progress(&self, outcomes: &[bool]) -> SessionProgress {
        let (due, ready_new) = self.queue();
        SessionProgress { outcomes: outcomes.to_vec(), due, ready_new }
    }

    fn mastered(&self) -> u32 {
        self.state.kcs.iter().filter(|s| s.level >= self.engine.cfg.mastery_level).count() as u32
    }

    fn next_due(&self) -> Option<Ts> {
        (0..self.state.kcs.len()).filter_map(|k| self.state.due_at(k, self.engine.cfg.target_r)).filter(|&t| t > self.now).min()
    }

    pub fn summary(&self, active: bool, started: bool) -> CourseSummary {
        let content = &self.course.content;
        let (due, ready_new) = self.queue();
        CourseSummary {
            id: self.course.id,
            title: content.title.clone(),
            origin: content.origin.clone(),
            provenance: if content.provenance == meno_engine::course::MODEL_GENERATED { Provenance::ModelGenerated } else { Provenance::Source },
            chunks: content.chunks.len() as u32,
            components: content.kcs.len() as u32,
            mastered: self.mastered(),
            mastery_level: self.engine.cfg.mastery_level,
            due,
            ready_new,
            unstarted: self.state.kcs.iter().filter(|s| s.mem.is_none()).count() as u32,
            placement: self.state.mode == Mode::Placement,
            started,
            next_due_ms: self.next_due(),
            active,
        }
    }

    pub fn session(&self, tally: &Summary, outcomes: &[bool]) -> SessionSummary {
        SessionSummary {
            questions: tally.questions as u32,
            episodes: outcomes.len() as u32,
            recalled: outcomes.iter().filter(|&&r| r).count() as u32,
            mastered: self.mastered(),
            components: self.state.kcs.len() as u32,
            mastery_level: self.engine.cfg.mastery_level,
            next_due_ms: self.next_due(),
            rejected_probes: tally.rejected_probes as u32,
            overclaims: tally.overclaims as u32,
        }
    }

    pub fn closed(&self, closed: &Closed, question: &str, answer: Option<&str>, hits: &[usize], turns: &[Turn], outcomes: &[bool]) -> ClosedEpisode {
        let r = &closed.record;
        let content = &self.course.content.kcs[r.kc];
        // The rubric says what the answer is, so it is spelt out only once
        // the answer has been reached or shown.
        let reveal = r.told || r.recalled;
        ClosedEpisode {
            kc: self.brief(r.kc),
            purpose: r.purpose.into(),
            rating: r.rating.into(),
            recalled: r.recalled,
            told: r.told,
            level_before: closed.level_before,
            level_after: r.level_after,
            now_ms: self.now,
            next_due_ms: self.state.due_at(r.kc, self.engine.cfg.target_r),
            question: question.to_string(),
            answer: answer.filter(|a| !a.trim().is_empty()).map(str::to_string),
            rubric: content.rubric.iter().enumerate().map(|(i, p)| RubricCheck { point: reveal.then(|| p.point.clone()), hit: hits.contains(&i) }).collect(),
            misconception: r.misconception.and_then(|m| self.misconception(r.kc, m)),
            prerequisite_checks: self.state.remediation.last().map(|f| f.suspects.iter().map(|&k| self.title(k)).collect()).unwrap_or_default(),
            credited: closed.credited.iter().map(|&(a, fraction)| FireCredit { kc: a as u32, title: self.title(a), fraction }).collect(),
            fire_trust: self.state.fire_trust(),
            source: if r.recalled && !r.told { passages(content, self.course) } else { Vec::new() },
            turns: turns.to_vec(),
            progress: self.progress(outcomes),
        }
    }

    pub fn map(&self, summary: CourseSummary, records: &[meno_core::ReviewRecord]) -> SkillMap {
        let graph = &self.engine.graph;
        let n = self.state.kcs.len();
        let mut layer = vec![0u32; n];
        for &k in graph.topo() {
            layer[k] = graph.parents(k).iter().map(|&(p, _)| layer[p] + 1).max().unwrap_or(0);
        }
        let nodes = graph
            .topo()
            .iter()
            .enumerate()
            .map(|(order, &k)| {
                let st = &self.state.kcs[k];
                let content = &self.course.content.kcs[k];
                let status = if st.mem.is_none() {
                    NodeStatus::New
                } else if st.inferred {
                    NodeStatus::Inferred
                } else if self.due(k) {
                    NodeStatus::Due
                } else if st.level >= self.engine.cfg.mastery_level {
                    NodeStatus::Mastered
                } else {
                    NodeStatus::Learning
                };
                let practise = self.engine.practise(self.state, k);
                KcNode {
                    kc: self.brief(k),
                    status,
                    belief: st.belief,
                    stability_days: st.mem.as_ref().map(|m| m.s),
                    due_ms: self.state.due_at(k, self.engine.cfg.target_r),
                    gates: Gates { unprompted: st.unprompted >= 1, edge_case: st.edge_pass, explain_why: st.explain_pass },
                    lapses: st.lapses,
                    layer: layer[k],
                    order: order as u32,
                    can_practise: practise.is_ok(),
                    practise_blocked: practise.err().map(str::to_string),
                    source: passages(content, self.course),
                    // Seen in a reveal, or reviewed directly at least once.
                    source_locked: st.told_at.is_none() && (st.mem.is_none() || st.inferred),
                    misconceptions: self.shown_misconceptions(k),
                }
            })
            .collect();
        let edges = self.course.content.edges.iter().map(|e| KcEdge { prereq: e.prereq as u32, dependent: e.dependent as u32, weight: e.weight }).collect();
        let pairs = reports::predictions(records);
        SkillMap {
            course: summary,
            nodes,
            edges,
            fire_trust: (self.engine.cfg.fire && self.state.kcs.iter().any(|s| s.mem_credit.is_some())).then(|| self.state.fire_trust()),
            log_loss: meno_core::metrics::calibration(&pairs, 10).map(|c| c.log_loss),
            scored: pairs.len() as u32,
            target_recall: self.engine.cfg.target_r,
            now_ms: self.now,
        }
    }
}
