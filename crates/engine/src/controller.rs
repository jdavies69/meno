//! One study session, driven by whoever is showing it. The controller owns no
//! decisions: the engine says what to do, the roles produce and judge text,
//! and every state change is an appended event. It never blocks on input; the
//! caller asks for the next step, shows it, and reports what the learner did.

use crate::Res;
use crate::guards::{self, Choices, QuestionScore, Worked};
use crate::llm::{Llm, LlmError};
use crate::roles::{self, ProbeCtx};
use crate::store::{Course, Store};
use meno_core::evidence::Verdict;
use meno_core::memory::Mem;
use meno_core::state::{Awaiting, Mode};
use meno_core::{Action, Attempt, Correctness, Engine, Event, EventKind, Evidence, Kc, KcGraph, ProbeKind, Purpose, ReviewRecord, State, Ts};
use std::sync::Arc;

/// A review due this soon is waited for instead of ending the sitting.
pub const SHORT_WAIT_MS: i64 = 10 * 60_000;

pub fn engine_for(course: &Course) -> Res<Engine> {
    let graph = KcGraph::new(course.content.kcs.len(), &course.content.edges).map_err(|e| format!("stored course graph is invalid: {e}"))?;
    let procedures = course.content.kcs.iter().enumerate().filter(|(_, kc)| kc.kind == "procedure").map(|(i, _)| i);
    Ok(Engine::new(graph, course.cfg.clone()).with_procedures(procedures))
}

/// Rebuild learner state from the log.
pub fn replay(store: &Store, course: &Course) -> Res<(Engine, State, Vec<ReviewRecord>)> {
    let engine = engine_for(course)?;
    let events: Vec<Event> = store.events(course.id)?.into_iter().map(|e| e.1).collect();
    let (state, records) = engine.replay(&course.params, &events)?;
    Ok((engine, state, records))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub questions: usize,
    pub episodes: usize,
    /// Questions where the model's attempts were all rejected and a template was used.
    pub fallback_probes: usize,
    /// Model questions rejected by the checks before one passed.
    pub rejected_probes: usize,
    /// Grades cut down because the grader claimed more than it could quote.
    pub overclaims: usize,
}

/// What a step needs from outside. The clock is read at the same points on
/// every path, so a scripted clock replays a session exactly.
pub struct Cx<'a> {
    pub store: &'a Store,
    pub course: &'a Course,
    pub llm: &'a dyn Llm,
    pub clock: &'a mut dyn FnMut() -> Ts,
}

#[derive(Debug)]
pub enum StudyError {
    /// The model could not be reached or did not answer usably. Nothing was recorded.
    Model(LlmError),
    Other(Box<dyn std::error::Error>),
}

impl std::fmt::Display for StudyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Model(e) => write!(f, "{e}"),
            Self::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for StudyError {}

impl From<Box<dyn std::error::Error>> for StudyError {
    fn from(e: Box<dyn std::error::Error>) -> Self {
        Self::Other(e)
    }
}

impl From<&str> for StudyError {
    fn from(e: &str) -> Self {
        Self::Other(e.into())
    }
}

/// An episode that has just closed, with what closing it changed.
#[derive(Clone, Debug, PartialEq)]
pub struct Closed {
    pub record: ReviewRecord,
    pub level_before: u8,
    /// Prerequisites whose credited memory moved, with the fraction of a
    /// repetition each received.
    pub credited: Vec<(Kc, f32)>,
}

/// A question that has been issued and is waiting for the learner.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub kc: Kc,
    pub probe: ProbeKind,
    pub depth: u8,
    pub purpose: Purpose,
    pub question: String,
    /// Answers to choose from, in the order to show them. Empty when the
    /// question is to be answered in writing.
    pub options: Vec<String>,
    /// The model's drafts were all rejected and a fixed template was used.
    pub fallback: bool,
    pub placement: bool,
    /// The source has been shown in this episode; this is the retest.
    pub after_reveal: bool,
    /// An earlier episode this question abandoned, if that closed it.
    pub abandoned: Option<Closed>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Nothing to do until `until`. `None` means nothing is scheduled at all.
    Idle { now: Ts, until: Option<Ts> },
    /// The source for `kc` is to be shown. The reveal has been recorded.
    Tell { kc: Kc, abandoned: Option<Closed> },
    Probe(Asked),
}

/// A graded answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Attempted {
    pub kc: Kc,
    pub verdict: Verdict,
    /// Rubric points the learner's own words were found to show.
    pub hits: Vec<usize>,
    pub score: QuestionScore,
    pub misconception: Option<u16>,
    pub placement: bool,
    pub closed: Option<Closed>,
    /// This answer settled placement.
    pub placement_finished: bool,
    /// The case worked through, now that it can be shown. See [`Conceded::worked`].
    pub worked: Option<Worked>,
}

/// The learner said they do not know.
#[derive(Clone, Debug, PartialEq)]
pub struct Conceded {
    pub kc: Kc,
    pub placement: bool,
    pub closed: Option<Closed>,
    pub placement_finished: bool,
    /// The case the question set, worked through. Present once nothing more
    /// will be asked before the learner is shown the answer: the episode has
    /// closed, or the source comes next. Never in placement, and not while a
    /// narrower question is still to come.
    pub worked: Option<Worked>,
}

/// Everything the prober is told about one question. It owns what it needs,
/// so the question can be written on another thread before it is wanted.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbePlan {
    pub course: i64,
    pub kc: Kc,
    pub kind: ProbeKind,
    narrower: bool,
    /// What the last answer did not show, when narrowing.
    missing: Vec<String>,
    retest: bool,
    prerequisites: Vec<Kc>,
    active_misconceptions: Vec<u16>,
    level: u8,
    stability_days: Option<f32>,
    retrievability: Option<f64>,
    lapses: u32,
    prior: Vec<String>,
    exam_stage: Option<u8>,
    previous_keys: Vec<String>,
    /// Answers to choose from are wanted with the question.
    choices: bool,
}

impl ProbePlan {
    fn ctx<'a>(&'a self, course: &'a Course) -> ProbeCtx<'a> {
        let content = &course.content.kcs[self.kc];
        ProbeCtx {
            kc: content,
            chunks: &course.content.chunks,
            kind: self.kind,
            prerequisites: self.prerequisites.iter().map(|&p| course.content.kcs[p].statement.as_str()).collect(),
            active_misconceptions: self.active_misconceptions.iter().filter_map(|&m| content.misconceptions.get(m as usize)).map(|m| m.id.as_str()).collect(),
            narrower: self.narrower,
            missing: self.missing.iter().map(String::as_str).collect(),
            retest: self.retest,
            level: self.level,
            stability_days: self.stability_days,
            retrievability: self.retrievability,
            lapses: self.lapses,
            prior: &self.prior,
            choices: self.choices,
        }
    }

    /// Write the question. `course` is the one the plan was made for.
    pub fn write(&self, llm: &dyn Llm, course: &Course) -> Result<roles::Probe, LlmError> {
        roles::probe_for_goal(llm, &self.ctx(course), self.exam_stage, &self.previous_keys)
    }

    /// Whether a question written to `other` is the one this plan asks for.
    /// Predicted recall is left out of the comparison: it falls with every
    /// second that passes, and a question written for it a moment earlier is
    /// still the question.
    pub fn same_question(&self, other: &Self) -> bool {
        let timeless = |p: &Self| Self { retrievability: None, ..p.clone() };
        timeless(self) == timeless(other)
    }
}

/// Somewhere questions are written before they are wanted.
pub trait Ahead {
    /// The question written to `plan`, waiting for it if it is still being
    /// written. `None` if there is none, or the model could not write it.
    fn take(&self, plan: &ProbePlan) -> Option<roles::Probe>;
}

/// What a complete answer is graded as, for looking ahead to what follows one.
fn full_marks() -> Evidence {
    Evidence { correctness: Correctness::Correct, reasoning_depth: 2, completeness: 1.0, misconception: None, needs_narrower_probe: false }
}

// An unanswered transcript has no grade yet. Persist its presentation in
// that slot until it is replaced by the actual mark. Older rows have NULL.
#[derive(serde::Serialize, serde::Deserialize)]
struct Presentation {
    pending_version: u8,
    purpose: Purpose,
    fallback: bool,
    choices: Option<Choices>,
    /// Absent on questions saved before any came with a worked case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worked: Option<Worked>,
}

#[derive(Clone, Debug, PartialEq)]
struct Pending {
    kc: Kc,
    /// The probe event, which keys the transcript row.
    seq: i64,
    question: String,
    placement: bool,
    /// The answers offered with it, if any were.
    choices: Option<Choices>,
    /// The case worked through, if the question came with one.
    worked: Option<Worked>,
}

/// A written answer in the latest episode that was marked short of a pass:
/// the one a second marking would look at.
#[derive(Clone, Debug, PartialEq)]
struct Disputable {
    kc: Kc,
    /// Which of the episode's answers it was, from 0.
    index: usize,
    /// The probe event, which keys the transcript row.
    seq: i64,
    question: String,
    answer: String,
    worked: Option<Worked>,
    /// What the first marking did not find in it.
    missing: Vec<String>,
    /// The first marking as it was written to the transcript.
    log: serde_json::Value,
    latency_ms: u32,
    confidence: Option<u8>,
}

/// What marking an answer comes to, however it was given.
struct Marked<'a> {
    answer: &'a str,
    log: String,
    evidence: Evidence,
    hits: Vec<usize>,
    score: QuestionScore,
    answer_chars: u32,
    /// How many options it was picked from, or 0 if it was written.
    options: u8,
}

const STALE: &str = "This course changed in another session. Close and reopen the library to review the latest question.";

pub struct Controller {
    course_id: i64,
    last_event: i64,
    pub engine: Engine,
    pub state: State,
    /// Requirements the last written answer missed, for narrowing.
    last_missing: Option<(Kc, Vec<String>)>,
    pending: Option<Pending>,
    disputable: Option<Disputable>,
    /// The event that closed the last episode to close.
    closed_at: Option<i64>,
    pub summary: Summary,
    /// Asked for a question before the model is. See [`Controller::foresee`].
    pub ahead: Option<Arc<dyn Ahead + Send + Sync>>,
    /// The learner answers by choosing: questions are written with answers
    /// to choose from. One already asked stays as it was asked.
    pub choices: bool,
}

impl Controller {
    pub fn open(store: &Store, course: &Course) -> Res<Self> {
        // Read before replay so a concurrent append cannot bless an older state.
        let (last_event, _) = store.study_position(course.id)?.ok_or(STALE)?;
        let (engine, state, _) = replay(store, course)?;
        let mut last_missing = None;
        if let Some(ep) = state.episode.as_ref().filter(|ep| !ep.attempts.is_empty()) {
            let last = store.recent_exchanges(course.id, ep.kc, 1)?.pop();
            if let Some((_, _, Some(grade))) = last
                && let Ok(mut log) = serde_json::from_str::<serde_json::Value>(&grade)
                && let Ok(missing) = serde_json::from_value(log["missing"].take())
            {
                last_missing = Some((ep.kc, missing));
            }
        }
        let ctl = Self { course_id: course.id, last_event, engine, state, last_missing, pending: None, disputable: None, closed_at: None, summary: Summary::default(), ahead: None, choices: false };
        ctl.ensure_current(store, course.id)?;
        Ok(ctl)
    }

    /// Check cached screens before use. The authoritative check is repeated
    /// inside every study transaction, including after a delayed tutor reply.
    pub fn ensure_current(&self, store: &Store, course: i64) -> Res<()> {
        if course != self.course_id || store.study_position(course)? != Some((self.last_event, self.state.kcs.len())) {
            return Err(STALE.into());
        }
        Ok(())
    }

    /// The course has had material added, as `grew` records, and `course` is
    /// what it is now. A sitting outside placement keeps its place: the
    /// question that is waiting is for a component that is still where it was.
    /// One in placement cannot go on, since placement ends when a course
    /// grows, and should be opened again instead.
    pub fn grown(&mut self, course: &Course, grew: &Event) -> Res<()> {
        if self.state.mode == Mode::Placement {
            return Err("a sitting in placement cannot follow a course that has grown".into());
        }
        let engine = engine_for(course)?;
        engine.apply(&mut self.state, grew)?;
        self.engine = engine;
        self.disputable = None;
        Ok(())
    }

    /// Change the plan: the components in `aside` are set aside, and every
    /// other one is in. Nothing is recorded if that is the plan already. A
    /// question waiting on a component that leaves the plan is dropped, and
    /// if that closes an episode with an answer in it, the episode comes back.
    pub fn replan(&mut self, cx: &mut Cx, aside: &[Kc]) -> Res<Option<Closed>> {
        let mut aside = aside.to_vec();
        aside.sort_unstable();
        aside.dedup();
        let now: Vec<Kc> = (0..self.state.kcs.len()).filter(|&k| self.state.kcs[k].aside).collect();
        if aside == now {
            return Ok(None);
        }
        let (_, closed) = self.record(cx, EventKind::Planned { aside: aside.clone() })?;
        if self.pending.as_ref().is_some_and(|p| aside.contains(&p.kc)) {
            self.pending = None;
        }
        if self.last_missing.as_ref().is_some_and(|m| aside.contains(&m.0)) {
            self.last_missing = None;
        }
        Ok(closed)
    }

    pub fn set_goal(&mut self, cx: &mut Cx, exam: bool) -> Res<()> {
        if self.state.exam != exam {
            self.record(cx, EventKind::StudyGoal { exam })?;
            self.pending = None;
            self.last_missing = None;
        }
        Ok(())
    }

    /// A question has been shown and not yet answered.
    pub fn awaiting_answer(&self) -> bool {
        self.pending.is_some()
    }

    /// Apply an event and, only if the engine accepts it, append it.
    fn record(&mut self, cx: &mut Cx, kind: EventKind) -> Res<(i64, Option<Closed>)> {
        self.record_with(cx, kind, |_, _| Ok(()))
    }

    fn record_answer(&mut self, cx: &mut Cx, kind: EventKind, p: &Pending, text: &str, log: &str) -> Res<Option<Closed>> {
        let course = cx.course.id;
        let (_, closed) = self.record_with(cx, kind, |store, _| {
            if !matches!(store.pending_probe(course, p.kc)?, Some((seq, question, _)) if seq == p.seq && question == p.question) {
                return Err(STALE.into());
            }
            store.save_transcript(course, p.seq, p.kc, &p.question, Some(text), Some(log))
        })?;
        Ok(closed)
    }

    // Grading or writing the next question has finished before the transaction.
    // A new prompt uses its own event sequence. An answer keeps the original one.
    fn record_with(&mut self, cx: &mut Cx, kind: EventKind, transcript: impl FnOnce(&Store, i64) -> Res<()>) -> Res<(i64, Option<Closed>)> {
        let ev = Event { ts: (cx.clock)(), kind };
        let before: Vec<(u8, Option<Mem>)> = self.state.kcs.iter().map(|k| (k.level, k.mem_credit)).collect();
        let mut staged = self.state.clone();
        let closed = self.engine.apply(&mut staged, &ev)?;
        let tx = cx.store.answer_transaction()?;
        self.ensure_current(cx.store, cx.course.id)?;
        let seq = cx.store.append(cx.course.id, &ev)?;
        transcript(cx.store, seq)?;
        if let Some(record) = &closed {
            cx.store.cache_review(cx.course.id, seq, record)?;
        }
        tx.commit()?;
        self.last_event = seq;
        self.state = staged;
        // Another episode has opened, so the last one is settled.
        if self.state.checkpoints.is_empty() {
            self.disputable = None;
        }
        let Some(record) = closed else { return Ok((seq, None)) };
        self.closed_at = Some(seq);
        self.summary.episodes += 1;
        let credited = self
            .engine
            .graph
            .credit(record.kc)
            .iter()
            .filter(|&&(a, _)| before[a].1 != self.state.kcs[a].mem_credit)
            .copied()
            .collect();
        let level_before = before[record.kc].0;
        Ok((seq, Some(Closed { record, level_before, credited })))
    }

    fn plan(&self, store: &Store, course: &Course, state: &State, last_missing: Option<&(Kc, Vec<String>)>, (kc, kind, depth): (Kc, ProbeKind, u8), now: Ts) -> Res<ProbePlan> {
        let st = &state.kcs[kc];
        let told = state.episode.as_ref().is_some_and(|ep| ep.kc == kc && ep.told);
        let narrower = depth > 0 && !told;
        let missing = match last_missing {
            Some((k, missing)) if *k == kc && narrower && !missing.is_empty() => missing.clone(),
            _ if narrower => course.content.kcs[kc].rubric.iter().map(|item| item.point.clone()).collect(),
            _ => Vec::new(),
        };
        let mut previous_keys = Vec::new();
        if state.exam {
            for (_, _, grade) in store.recent_exchanges(course.id, kc, i64::MAX as usize)? {
                if let Some(raw) = grade
                    && let Ok(log) = serde_json::from_str::<serde_json::Value>(&raw)
                    && let Some(i) = log["choice"]["correct"].as_u64()
                    && let Some(key) = log["choice"]["options"][i as usize].as_str() {
                    previous_keys.push(key.to_owned());
                }
            }
        }
        Ok(ProbePlan {
            exam_stage: state.exam.then_some(if state.mode == Mode::Placement { 0 } else { st.exam_streak.min(3) + 1 }),
            previous_keys,
            course: course.id,
            kc,
            kind,
            narrower,
            missing,
            retest: told,
            prerequisites: self.engine.planned_parents(state, kc),
            active_misconceptions: st.misconceptions.iter().copied().collect(),
            level: st.level,
            stability_days: st.mem.as_ref().map(|m| m.s),
            retrievability: state.retrievability(kc, now),
            lapses: st.lapses,
            prior: store.prior_questions(course.id, kc)?,
            choices: self.choices || state.exam,
        })
    }

    /// The questions that will be wanted next, as far as that can be known
    /// before the learner acts, so that they can be written in the meantime.
    /// With nothing waiting on the learner, that is the next question. With a
    /// placement question waiting, it is the one that follows each way the
    /// answer can go: placement shows nothing between questions, so writing
    /// the next one is the whole of the wait. The same holds for a wrong pick
    /// from the answers on offer: it is marked at once, and the narrower
    /// question follows with nothing shown in between. What follows a written
    /// answer outside placement depends on how it is marked, and is not
    /// foreseen. Nothing is recorded.
    pub fn foresee(&self, store: &Store, course: &Course, now: Ts) -> Res<Vec<ProbePlan>> {
        let mut plans: Vec<ProbePlan> = Vec::new();
        let mut after = |state: &State, last_missing: Option<&(Kc, Vec<String>)>| -> Res<()> {
            if let Action::Probe { kc, probe, depth, .. } = self.engine.next_action(state, now) {
                let plan = self.plan(store, course, state, last_missing, (kc, probe, depth), now)?;
                if !plans.iter().any(|p| p.same_question(&plan)) {
                    plans.push(plan);
                }
            }
            Ok(())
        };
        let Some(p) = &self.pending else {
            after(&self.state, self.last_missing.as_ref())?;
            return Ok(plans);
        };
        // The ways the answer can go, as the evidence each leaves and how many
        // options it was picked from.
        let offered = p.choices.as_ref().map_or(0, |c| c.options.len() as u8);
        let mut ways: Vec<(Evidence, u8)> = Vec::new();
        if p.placement {
            ways.push(if offered > 0 { (guards::chosen(true, None), offered) } else { (full_marks(), 0) });
            ways.push((guards::no_answer(), 0));
        }
        if offered > 0 {
            ways.push((guards::chosen(false, None), offered));
        }
        for (evidence, options) in ways {
            let mut state = self.state.clone();
            let attempt = Attempt { evidence, latency_ms: 0, answer_chars: 0, confidence: None, options };
            if self.engine.apply(&mut state, &Event { ts: now, kind: EventKind::AttemptGraded { kc: p.kc, attempt } }).is_ok() {
                after(&state, None)?;
            }
        }
        Ok(plans)
    }

    fn act(&mut self, cx: &mut Cx, action: Action, now: Ts) -> Result<Step, StudyError> {
        match action {
            Action::Idle { until } => Ok(Step::Idle { now, until }),
            Action::Tell { kc } => {
                let (_, abandoned) = self.record(cx, EventKind::Told { kc })?;
                self.pending = None;
                Ok(Step::Tell { kc, abandoned })
            }
            Action::Probe { kc, probe, depth, purpose } => {
                let plan = self.plan(cx.store, cx.course, &self.state, self.last_missing.as_ref(), (kc, probe, depth), (cx.clock)())?;
                // A model that cannot be reached leaves the log untouched.
                let asked = match self.ahead.as_ref().and_then(|a| a.take(&plan)) {
                    Some(written) => written,
                    None => plan.write(cx.llm, cx.course).map_err(StudyError::Model)?,
                };
                let placement = self.state.mode == Mode::Placement;
                let presentation = Presentation {
                    pending_version: 1, purpose, fallback: asked.fallback, choices: asked.choices.clone(), worked: asked.worked.clone(),
                };
                let raw = serde_json::to_string(&presentation).map_err(|e| StudyError::Other(e.into()))?;
                let course = cx.course.id;
                let (seq, abandoned) = self.record_with(cx, EventKind::ProbeIssued { kc, probe, depth }, |store, seq| {
                    store.save_transcript(course, seq, kc, &asked.question, None, Some(&raw))
                })?;
                self.summary.rejected_probes += usize::from(!asked.rejected.is_empty());
                self.summary.fallback_probes += usize::from(asked.fallback);
                self.summary.questions += 1;
                let after_reveal = self.state.episode.as_ref().is_some_and(|ep| ep.told);
                let options = asked.choices.as_ref().map(|c| c.options.clone()).unwrap_or_default();
                self.pending = Some(Pending { kc, seq, question: asked.question.clone(), placement, choices: asked.choices, worked: asked.worked });
                Ok(Step::Probe(Asked { kc, probe, depth, purpose, question: asked.question, options, fallback: asked.fallback, placement, after_reveal, abandoned }))
            }
        }
    }

    /// What the engine wants done now, carried out as far as it can be
    /// without the learner: a question is written and issued, a reveal is
    /// recorded.
    pub fn next(&mut self, cx: &mut Cx) -> Result<Step, StudyError> {
        self.ensure_current(cx.store, cx.course.id)?;
        if let Some(ep) = &self.state.episode
            && ep.awaiting == meno_core::state::Awaiting::Answer
            && let Some((seq, question, raw)) = cx.store.pending_probe(cx.course.id, ep.kc)?
        {
            let saved: Presentation = serde_json::from_str(&raw).map_err(|e| StudyError::Other(e.into()))?;
            if saved.pending_version != 1 || (self.state.exam && saved.choices.is_none())
                || saved.choices.as_ref().is_some_and(|c| {
                    c.options.len() != guards::DISTRACTORS + 1 || c.correct >= c.options.len()
                        || c.misconceptions.len() != c.options.len()
                        || c.misconceptions.iter().flatten().any(|&i| i as usize >= cx.course.content.kcs[ep.kc].misconceptions.len())
                })
            {
                return Err("Invalid saved question. No answer has been recorded.".into());
            }
            let options = saved.choices.as_ref().map(|c| c.options.clone()).unwrap_or_default();
            self.pending = Some(Pending { kc: ep.kc, seq, question: question.clone(), placement: ep.placement, choices: saved.choices, worked: saved.worked });
            return Ok(Step::Probe(Asked {
                kc: ep.kc, probe: ep.probe, depth: ep.depth, purpose: saved.purpose, question, options,
                fallback: saved.fallback, placement: ep.placement, after_reveal: ep.told, abandoned: None,
            }));
        }
        let now = (cx.clock)();
        let action = self.engine.next_action(&self.state, now);
        self.act(cx, action, now)
    }

    /// The learner asked for `kc` out of turn. The engine may refuse.
    pub fn practise(&mut self, cx: &mut Cx, kc: Kc) -> Result<Step, StudyError> {
        self.ensure_current(cx.store, cx.course.id)?;
        let now = (cx.clock)();
        let action = self.engine.practise(&self.state, kc)?;
        self.act(cx, action, now)
    }

    /// Grade the answer to the waiting question. If the grader cannot be
    /// reached nothing is recorded and the question stays waiting, so the
    /// same answer can be sent again.
    pub fn answer(&mut self, cx: &mut Cx, answer: &str, confidence: Option<u8>, latency_ms: u32) -> Result<Attempted, StudyError> {
        self.ensure_current(cx.store, cx.course.id)?;
        let p = self.pending.clone().ok_or("no question is waiting for an answer")?;
        let content = &cx.course.content.kcs[p.kc];
        let pass = self.engine.cfg.rating.pass_completeness;
        let (graded, raw) = roles::grade(cx.llm, &p.question, answer, content, &cx.course.content.chunks, pass, p.worked.as_ref()).map_err(StudyError::Model)?;
        let verdict = graded.evidence.verdict(&self.engine.cfg.rating);
        let mut log = serde_json::json!({ "evidence": graded.evidence, "hits": graded.hits, "score": graded.score, "missing": graded.missing, "struck": graded.notes, "grader": raw });
        if let Some(worked) = &p.worked {
            log["worked"] = serde_json::json!(worked);
        }
        let marked = Marked { answer, log: log.to_string(), evidence: graded.evidence, hits: graded.hits, score: graded.score, answer_chars: answer.chars().count() as u32, options: 0 };
        let index = self.state.episode.as_ref().map_or(0, |ep| ep.attempts.len());
        let attempted = self.attempted(cx, &p, marked, verdict, confidence, latency_ms)?;
        self.summary.overclaims += usize::from(graded.overclaimed);
        // The first answer to fall short is the one that set the episode's
        // course, so it is the one a second marking is for.
        if !p.placement && verdict != Verdict::Pass && self.disputable.is_none() {
            let confidence = confidence.filter(|c| (1..=5).contains(c));
            self.disputable = Some(Disputable { kc: p.kc, index, seq: p.seq, question: p.question.clone(), answer: answer.to_string(), worked: p.worked.clone(), missing: graded.missing.clone(), log, latency_ms, confidence });
        }
        self.last_missing = Some((p.kc, graded.missing));
        Ok(attempted)
    }

    /// Mark the option picked for the waiting question. No model is asked:
    /// which option is right was settled when the question was written, so
    /// this cannot fail for want of one.
    pub fn choose(&mut self, cx: &mut Cx, option: usize, confidence: Option<u8>, latency_ms: u32) -> Result<Attempted, StudyError> {
        let p = self.pending.clone().ok_or("no question is waiting for an answer")?;
        let choices = p.choices.as_ref().ok_or("the waiting question has no options to choose from")?;
        let picked = choices.options.get(option).ok_or("that is not one of the options")?;
        let right = option == choices.correct;
        let evidence = guards::chosen(right, choices.misconceptions[option]);
        let verdict = evidence.verdict(&self.engine.cfg.rating);
        // An exam item may test just one application. No rubric mapping is
        // supplied for its options. Preserve legacy whole-lesson choice grading.
        let hits: Vec<usize> = if right && !self.state.exam { (0..cx.course.content.kcs[p.kc].rubric.len()).collect() } else { Vec::new() };
        let score = QuestionScore { hits: usize::from(right), points: 1 };
        let log = serde_json::json!({ "evidence": evidence, "hits": hits, "score": score, "choice": { "options": choices.options, "correct": choices.correct, "picked": option } });
        // Nothing was typed, so all of the latency was thinking.
        let marked = Marked { answer: picked, log: log.to_string(), evidence, hits, score, answer_chars: 0, options: choices.options.len() as u8 };
        self.attempted(cx, &p, marked, verdict, confidence, latency_ms)
    }

    /// Record a marked answer to `p` and say what followed from it.
    fn attempted(&mut self, cx: &mut Cx, p: &Pending, marked: Marked<'_>, verdict: Verdict, confidence: Option<u8>, latency_ms: u32) -> Result<Attempted, StudyError> {
        // Placement asks for no self-assessment, and none is taken.
        let confidence = confidence.filter(|c| !p.placement && (1..=5).contains(c));
        let misconception = marked.evidence.misconception;
        let attempt = Attempt { evidence: marked.evidence, latency_ms, answer_chars: marked.answer_chars, confidence, options: marked.options };
        let closed = self.record_answer(cx, EventKind::AttemptGraded { kc: p.kc, attempt }, p, marked.answer, &marked.log)?;
        self.last_missing = None;
        self.pending = None;
        Ok(Attempted {
            worked: self.showable(p, closed.is_some()),
            kc: p.kc,
            verdict,
            hits: marked.hits,
            score: marked.score,
            misconception,
            placement: p.placement,
            closed,
            placement_finished: self.placement_just_ended(p.placement),
        })
    }

    /// The working for `p`, if the learner may see it now.
    fn showable(&self, p: &Pending, closed: bool) -> Option<Worked> {
        let told_next = self.state.episode.as_ref().is_some_and(|ep| ep.kc == p.kc && ep.awaiting == Awaiting::Tell);
        p.worked.clone().filter(|_| !p.placement && (closed || told_next))
    }

    /// An answer in the latest episode was marked short of a pass, and can be
    /// marked a second time.
    pub fn can_dispute(&self) -> bool {
        self.disputable.is_some()
    }

    /// The question whose answer a second marking would look at.
    pub fn disputed_question(&self) -> Option<&str> {
        self.disputable.as_ref().map(|d| d.question.as_str())
    }

    /// Mark the disputed answer a second time. If it passes, that is
    /// appended to the log and the episode closes as though the answer had
    /// passed when it was given: `Some`, with the episode as it now stands.
    /// If it does not, nothing about the learner changes: `None`. Either way
    /// the second marking is kept in the transcript beside the first, and an
    /// answer is looked at again once. If the model cannot be reached nothing
    /// is recorded and the request can be made again.
    pub fn dispute(&mut self, cx: &mut Cx, reason: Option<&str>) -> Result<Option<Attempted>, StudyError> {
        self.ensure_current(cx.store, cx.course.id)?;
        let d = self.disputable.clone().ok_or("there is no marked answer to look at again")?;
        let before: Vec<(u8, Option<Mem>)> = match self.state.checkpoints.get(d.index) {
            Some(at) => at.state.kcs.iter().map(|k| (k.level, k.mem_credit)).collect(),
            None => return Err("that answer can no longer be looked at again".into()),
        };
        let content = &cx.course.content.kcs[d.kc];
        let pass = self.engine.cfg.rating.pass_completeness;
        let (graded, raw) = roles::regrade(cx.llm, &d.question, &d.answer, content, &cx.course.content.chunks, pass, d.worked.as_ref(), &d.missing, reason).map_err(StudyError::Model)?;
        let verdict = graded.evidence.verdict(&self.engine.cfg.rating);
        let changed = verdict == Verdict::Pass;
        let mut log = d.log.clone();
        log["second_marking"] = serde_json::json!({
            "reason": reason, "changed": changed, "evidence": graded.evidence, "hits": graded.hits, "score": graded.score,
            "missing": graded.missing, "struck": graded.notes, "grader": raw,
        });
        let log = log.to_string();
        let save = || cx.store.save_transcript(cx.course.id, d.seq, d.kc, &d.question, Some(&d.answer), Some(&log));
        if !changed {
            let tx = cx.store.answer_transaction()?;
            self.ensure_current(cx.store, cx.course.id)?;
            save()?;
            tx.commit().map_err(|e| StudyError::Other(e.into()))?;
            self.disputable = None;
            self.summary.overclaims += usize::from(graded.overclaimed);
            return Ok(None);
        }

        let attempt = Attempt { evidence: graded.evidence, latency_ms: d.latency_ms, answer_chars: d.answer.chars().count() as u32, confidence: d.confidence, options: 0 };
        let ev = Event { ts: (cx.clock)(), kind: EventKind::Regraded { kc: d.kc, index: d.index, attempt } };
        let had_closed = Engine::supersedes(&self.state, &ev);
        let mut staged = self.state.clone();
        let record = self.engine.apply(&mut staged, &ev).map_err(|e| StudyError::Other(e.into()))?.ok_or("a second marking that passes closes the episode")?;
        let tx = cx.store.answer_transaction()?;
        self.ensure_current(cx.store, cx.course.id)?;
        save()?;
        let seq = cx.store.append(cx.course.id, &ev)?;
        // One review per episode: the second marking takes the first one's place.
        let closing = self.closed_at.filter(|_| had_closed).unwrap_or(seq);
        cx.store.cache_review(cx.course.id, closing, &record)?;
        tx.commit().map_err(|e| StudyError::Other(e.into()))?;
        self.last_event = seq;
        self.state = staged;
        self.disputable = None;
        self.summary.overclaims += usize::from(graded.overclaimed);
        self.closed_at = Some(closing);
        self.summary.episodes += usize::from(!had_closed);
        // Whatever was asked after that answer is no longer waiting.
        self.pending = None;
        self.last_missing = None;
        let credited = self.engine.graph.credit(record.kc).iter().filter(|&&(a, _)| before[a].1 != self.state.kcs[a].mem_credit).copied().collect();
        let level_before = before[record.kc].0;
        Ok(Some(Attempted {
            kc: d.kc,
            verdict,
            hits: graded.hits,
            score: graded.score,
            misconception: None,
            placement: false,
            closed: Some(Closed { record, level_before, credited }),
            placement_finished: false,
            worked: d.worked,
        }))
    }

    /// "I don't know." Leads to the source, or, where no reveal is on offer
    /// (placement, or the source was already shown), counts as a miss.
    pub fn give_up(&mut self, cx: &mut Cx, latency_ms: u32) -> Result<Conceded, StudyError> {
        let p = self.pending.clone().ok_or("no question is waiting for an answer")?;
        let told = self.state.episode.as_ref().is_some_and(|ep| ep.told);
        let kind = if p.placement || told {
            let attempt = Attempt { evidence: guards::no_answer(), latency_ms, answer_chars: 0, confidence: None, options: 0 };
            EventKind::AttemptGraded { kc: p.kc, attempt }
        } else {
            EventKind::GaveUp { kc: p.kc }
        };
        let closed = self.record_answer(cx, kind, &p, "", "gave_up")?;
        self.pending = None;
        Ok(Conceded { kc: p.kc, placement: p.placement, worked: self.showable(&p, closed.is_some()), closed, placement_finished: self.placement_just_ended(p.placement) })
    }

    /// End placement early. Everything is then treated as new.
    pub fn skip_placement(&mut self, cx: &mut Cx) -> Result<(), StudyError> {
        if self.state.mode != Mode::Placement {
            return Err("placement is not running".into());
        }
        self.record(cx, EventKind::DiagSkipped)?;
        self.pending = None;
        Ok(())
    }

    fn placement_just_ended(&self, was_placement: bool) -> bool {
        was_placement && self.state.mode == Mode::Tutoring
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::offline::{OfflineTutor, sample_course};
    use meno_core::{EngineCfg, Rating};

    struct Rig {
        store: Store,
        course: Course,
        llm: OfflineTutor,
        clock: Ts,
    }

    impl Rig {
        fn new(placement: bool) -> Rig {
            let mut store = Store::in_memory().unwrap();
            let mut cfg = EngineCfg::default();
            cfg.diag.enabled = placement;
            let id = store.create_course(&sample_course(), &cfg, &[], 0).unwrap();
            let course = store.load_course(id).unwrap();
            Rig { store, course, llm: OfflineTutor::new(), clock: 1_000 }
        }

        fn with<T>(&mut self, f: impl FnOnce(&mut Cx) -> T) -> T {
            let clock = &mut self.clock;
            let mut tick = || {
                *clock += 20_000;
                *clock
            };
            f(&mut Cx { store: &self.store, course: &self.course, llm: &self.llm, clock: &mut tick })
        }

        /// As `with`, but any call to a model fails.
        fn without_model<T>(&mut self, f: impl FnOnce(&mut Cx) -> T) -> T {
            let clock = &mut self.clock;
            let mut tick = || {
                *clock += 20_000;
                *clock
            };
            f(&mut Cx { store: &self.store, course: &self.course, llm: &Down, clock: &mut tick })
        }
    }

    /// The answers offered with the waiting question.
    fn offered(ctl: &Controller) -> Choices {
        ctl.pending.as_ref().and_then(|p| p.choices.clone()).expect("a question with options is waiting")
    }

    /// A model that cannot be reached.
    struct Down;

    impl Llm for Down {
        fn complete(&self, _: &crate::llm::Request) -> Result<serde_json::Value, LlmError> {
            Err(LlmError::Http("connection refused".into()))
        }

        fn describe(&self) -> String {
            "down".into()
        }
    }

    /// Hands over a marked question for each of the plans it was given, and nothing for any other.
    struct Written(Vec<ProbePlan>);

    impl Ahead for Written {
        fn take(&self, plan: &ProbePlan) -> Option<roles::Probe> {
            let i = self.0.iter().position(|p| p.same_question(plan))?;
            Some(roles::Probe { question: format!("Written ahead, number {i}?"), choices: None, worked: None, fallback: false, rejected: Vec::new() })
        }
    }

    const QUORUM: &str = "Any two majorities of the same cluster always share at least one server, and because each server grants only one vote in a term that shared server cannot back both candidates.";

    #[test]
    fn a_first_exposure_goes_question_source_retest_and_closes_as_a_lapse() {
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();

        let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a question") };
        assert_eq!((q.kc, q.depth, q.purpose, q.placement, q.after_reveal), (0, 0, Purpose::Introduce, false, false));
        assert!(ctl.awaiting_answer());

        // Not knowing leads to the source, which is recorded as shown.
        let gave = rig.with(|cx| ctl.give_up(cx, 4_000)).unwrap();
        assert_eq!(gave.closed, None);
        assert_eq!(rig.with(|cx| ctl.next(cx)).unwrap(), Step::Tell { kc: 0, abandoned: None });

        // The retest is answered well, and it is still a lapse.
        let Step::Probe(retest) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected the retest") };
        assert!(retest.after_reveal && retest.depth == 1);
        let done = rig.with(|cx| ctl.answer(cx, QUORUM, Some(4), 30_000)).unwrap();
        assert_eq!((done.verdict, done.hits.clone(), done.score), (Verdict::Pass, vec![0, 1], QuestionScore { hits: 2, points: 2 }));
        let closed = done.closed.expect("the retest closes the episode");
        assert_eq!((closed.record.rating, closed.record.told, closed.level_before, closed.record.level_after), (Rating::Again, true, 0, 1));
        assert!(closed.credited.is_empty());
        assert_eq!((ctl.summary.questions, ctl.summary.episodes), (2, 1));

        // What was written reproduces the controller's state.
        let (_, replayed, records) = replay(&rig.store, &rig.course).unwrap();
        assert_eq!(replayed, ctl.state);
        assert_eq!(records.len(), 1);
    }

    /// Study the sample, answering everything in full, until a procedure is
    /// asked to be carried out. That question is left waiting.
    fn until_apply(rig: &mut Rig, ctl: &mut Controller) -> Asked {
        for _ in 0..80 {
            rig.clock += 86_400_000;
            match rig.with(|cx| ctl.next(cx)).unwrap() {
                Step::Probe(q) if q.probe == ProbeKind::Apply => return q,
                Step::Probe(q) => {
                    let full = rig.course.content.kcs[q.kc].rubric.iter().map(|r| r.point.as_str()).collect::<Vec<_>>().join(" ");
                    rig.with(|cx| ctl.answer(cx, &full, None, 30_000)).unwrap();
                }
                _ => {}
            }
        }
        panic!("no procedure was asked to be carried out");
    }

    #[test]
    fn a_procedure_is_carried_out_on_a_case_and_the_working_is_shown_once_it_cannot_help() {
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        let q = until_apply(&mut rig, &mut ctl);
        let kc = rig.course.content.kcs[q.kc].clone();
        // Only a procedure, never its first question, and the sample's own case passed the checks.
        assert_eq!((kc.kind.as_str(), q.depth, q.fallback, q.purpose), ("procedure", 0, false, Purpose::Review));
        assert!(ctl.pending.as_ref().unwrap().worked.is_some());
        // Closing and reopening asks the same question with the same working.
        let mut reopened = Controller::open(&rig.store, &rig.course).unwrap();
        rig.with(|cx| reopened.next(cx)).unwrap();
        assert_eq!(reopened.pending, ctl.pending);
        let asked_of_others = rig.store.events(rig.course.id).unwrap().into_iter().any(|e| match e.1.kind {
            EventKind::ProbeIssued { kc, probe: ProbeKind::Apply, .. } => rig.course.content.kcs[kc].kind != "procedure",
            _ => false,
        });
        assert!(!asked_of_others);

        // Half an answer: a narrower question is coming, so the working stays back.
        let one_point = if kc.slug == "commit-current-term" { "Counting replicas is never enough for an earlier one." } else { kc.rubric[0].point.as_str() };
        let half = rig.with(|cx| ctl.answer(cx, one_point, None, 20_000)).unwrap();
        assert_eq!((half.verdict, half.closed.is_none(), half.worked.is_none()), (Verdict::Vague, true, true));
        // The narrower question has no case of its own, and is asked all the same.
        let Step::Probe(narrow) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a narrower question") };
        assert_eq!((narrow.probe, narrow.depth, narrow.fallback), (ProbeKind::Apply, 1, false));
        assert!(ctl.pending.as_ref().unwrap().worked.is_none());
    }

    #[test]
    fn the_working_comes_with_the_close_or_the_source_and_the_marker_has_it() {
        use crate::llm::{Request, Role};
        use std::sync::Mutex;

        /// The offline tutor, keeping what the grader was sent.
        struct Watched(OfflineTutor, Mutex<Vec<String>>);
        impl Llm for Watched {
            fn offline_notes(&self) -> bool {
                self.0.offline_notes()
            }
            fn complete(&self, req: &Request) -> Result<serde_json::Value, LlmError> {
                if req.role == Role::Grader {
                    self.1.lock().unwrap().push(req.user.to_string());
                }
                self.0.complete(req)
            }
            fn describe(&self) -> String {
                self.0.describe()
            }
        }

        // Answered in full: the episode closes and the working is shown with it.
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        let q = until_apply(&mut rig, &mut ctl);
        let full = rig.course.content.kcs[q.kc].rubric.iter().map(|r| r.point.as_str()).collect::<Vec<_>>().join(" ");
        let llm = Watched(OfflineTutor::new(), Mutex::new(Vec::new()));
        let mut tick = || 900 * 86_400_000;
        let done = ctl.answer(&mut Cx { store: &rig.store, course: &rig.course, llm: &llm, clock: &mut tick }, &full, None, 30_000).unwrap();
        assert!(done.closed.is_some());
        let worked = done.worked.expect("the working is shown when the episode closes");
        assert!(worked.steps.len() >= 2 && !worked.result.is_empty());
        let sent = llm.1.lock().unwrap();
        assert!(sent[0].contains("\nWorked solution:\n  step 1: ") && sent[0].contains(&format!("\n  result: {}\n", worked.result)), "{}", sent[0]);
        // It is kept with the transcript.
        let (_, _, grade) = rig.store.recent_exchanges(rig.course.id, q.kc, 1).unwrap().pop().unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&grade.unwrap()).unwrap()["worked"]["result"], worked.result.as_str());

        // Not known: the source comes next, and the working with it.
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        until_apply(&mut rig, &mut ctl);
        let gave = rig.with(|cx| ctl.give_up(cx, 5_000)).unwrap();
        assert!(gave.closed.is_none() && gave.worked.is_some());
        assert!(matches!(rig.with(|cx| ctl.next(cx)).unwrap(), Step::Tell { .. }));
    }

    #[test]
    fn a_partial_answer_is_narrowed_and_a_failed_grade_leaves_the_question_waiting() {
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        // Learn the first component, then come back to it as a review.
        rig.with(|cx| ctl.next(cx)).unwrap();
        rig.with(|cx| ctl.answer(cx, QUORUM, None, 30_000)).unwrap();
        rig.clock += 3 * 86_400_000;
        let Step::Probe(q) = rig.with(|cx| ctl.practise(cx, 0)).unwrap() else { panic!("expected a review") };
        assert_eq!((q.kc, q.purpose), (0, Purpose::Review));

        // A grader that cannot be reached: nothing recorded, the question still waits.
        let before = rig.store.events(rig.course.id).unwrap().len();
        let mut tick = || 0;
        let failed = ctl.answer(&mut Cx { store: &rig.store, course: &rig.course, llm: &Down, clock: &mut tick }, QUORUM, None, 1_000);
        assert!(matches!(failed, Err(StudyError::Model(_))));
        assert!(ctl.awaiting_answer());
        assert_eq!(rig.store.events(rig.course.id).unwrap().len(), before);

        // A structurally invalid mark, even with lesson hits, cannot close
        // a review or leave an attempt behind on retry.
        struct NoChecks;
        impl Llm for NoChecks {
            fn complete(&self, _: &crate::llm::Request) -> Result<serde_json::Value, LlmError> {
                Ok(serde_json::json!({
                    "rubric_hits":[{"point":0,"learner_quote":"Two majorities"}],
                    "contradiction":"", "misconception_hit":null, "correctness":"correct",
                    "reasoning_depth":2, "answer_completeness":1.0, "needs_narrower_probe":false
                }))
            }
            fn describe(&self) -> String { "fictional missing checks".into() }
        }
        let failed = ctl.answer(&mut Cx { store: &rig.store, course: &rig.course, llm: &NoChecks, clock: &mut tick }, QUORUM, None, 1_000);
        assert!(matches!(failed, Err(StudyError::Model(LlmError::Unscored(_)))));
        assert!(ctl.awaiting_answer());
        assert_eq!(rig.store.events(rig.course.id).unwrap().len(), before);

        // Half an answer: one point shown, a narrower question follows.
        let half = rig.with(|cx| ctl.answer(cx, "Two majorities of the same cluster always share a server.", None, 20_000)).unwrap();
        assert_eq!((half.verdict, half.hits.clone(), half.closed.is_none()), (Verdict::Vague, vec![0], true));
        let Step::Probe(narrow) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a narrower question") };
        assert_eq!((narrow.kc, narrow.depth, narrow.after_reveal), (0, 1, false));
        let done = rig.with(|cx| ctl.answer(cx, QUORUM, None, 20_000)).unwrap();
        assert_eq!(done.closed.unwrap().record.rating, Rating::Hard);
    }

    #[test]
    fn a_follow_up_targets_the_missing_requirement_and_scores_only_that_question() {
        use crate::llm::{Request, Role};
        use serde_json::{Value, json};

        struct QuestionGrader(bool);
        impl Llm for QuestionGrader {
            fn complete(&self, req: &Request) -> Result<Value, LlmError> {
                assert_eq!(req.role, Role::Grader);
                let gap = json!({ "criterion": "A server cannot back both candidates in one election.", "learner_quote": if self.0 { "It has only one vote" } else { "" } });
                let checks = if self.0 { vec![gap] } else {
                    vec![json!({ "criterion": "The two majorities overlap.", "learner_quote": "They share a server" }), gap]
                };
                Ok(json!({
                    "question_checks": checks, "rubric_hits": [], "contradiction": "", "misconception_hit": null,
                    "correctness": if self.0 { "correct" } else { "partial" }, "reasoning_depth": 2,
                    "answer_completeness": if self.0 { 1.0 } else { 0.5 }, "needs_narrower_probe": !self.0,
                }))
            }

            fn describe(&self) -> String { "question grader".into() }
        }

        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        rig.with(|cx| ctl.next(cx)).unwrap();
        rig.with(|cx| ctl.answer(cx, QUORUM, None, 30_000)).unwrap();
        rig.clock += 3 * 86_400_000;
        rig.with(|cx| ctl.practise(cx, 0)).unwrap();
        let partial = rig.with(|cx| {
            let mut cx = Cx { llm: &QuestionGrader(false), clock: &mut *cx.clock, ..*cx };
            ctl.answer(&mut cx, "They share a server", None, 20_000)
        }).unwrap();
        assert_eq!((partial.verdict, partial.score), (Verdict::Vague, QuestionScore { hits: 1, points: 2 }));

        let mut reopened = Controller::open(&rig.store, &rig.course).unwrap();
        let plans = reopened.foresee(&rig.store, &rig.course, rig.clock).unwrap();
        let [plan] = plans.as_slice() else { panic!("expected one follow-up plan, got {plans:?}") };
        assert_eq!(plan.missing, ["A server cannot back both candidates in one election."]);
        let Step::Probe(follow_up) = rig.with(|cx| reopened.next(cx)).unwrap() else { panic!("expected a follow-up") };
        assert_eq!(follow_up.depth, 1);

        let done = rig.with(|cx| {
            let mut cx = Cx { llm: &QuestionGrader(true), clock: &mut *cx.clock, ..*cx };
            reopened.answer(&mut cx, "It has only one vote", None, 20_000)
        }).unwrap();
        assert_eq!((done.verdict, done.score), (Verdict::Pass, QuestionScore { hits: 1, points: 1 }));
        assert!(done.closed.is_some());
    }

    #[test]
    fn a_second_marking_that_passes_is_appended_and_one_that_does_not_changes_nothing() {
        use crate::llm::{Request, Role};
        use serde_json::{Value, json};
        use std::cell::Cell;

        /// Marks the first time as partial and any later time as told to.
        struct Marker(Cell<usize>, bool);
        impl Llm for Marker {
            fn complete(&self, req: &Request) -> Result<Value, LlmError> {
                assert_eq!(req.role, Role::Grader);
                let second = self.0.replace(self.0.get() + 1) > 0;
                assert_eq!(second, req.user.contains("Second marking."));
                let pass = second && self.1;
                Ok(json!({
                    "question_checks": [{ "criterion": "The two majorities overlap.", "learner_quote": if pass { "share a server" } else { "" } }],
                    "rubric_hits": [], "contradiction": "", "misconception_hit": null, "correctness": if pass { "correct" } else { "partial" },
                    "reasoning_depth": 2, "answer_completeness": if pass { 1.0 } else { 0.0 }, "needs_narrower_probe": !pass,
                }))
            }

            fn describe(&self) -> String { "marker".into() }
        }

        for upheld in [true, false] {
            let mut rig = Rig::new(false);
            let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
            rig.with(|cx| ctl.next(cx)).unwrap();
            rig.with(|cx| ctl.answer(cx, QUORUM, None, 30_000)).unwrap();
            assert!(!ctl.can_dispute(), "a pass leaves nothing to dispute");
            rig.clock += 3 * 86_400_000;
            rig.with(|cx| ctl.practise(cx, 0)).unwrap();

            // Marked partial, so a narrower question follows; that one is passed and the review closes as Hard.
            let marker = Marker(Cell::new(0), upheld);
            let partial = rig.with(|cx| ctl.answer(&mut Cx { llm: &marker, clock: &mut *cx.clock, ..*cx }, "They share a server", Some(4), 20_000)).unwrap();
            assert_eq!((partial.verdict, ctl.can_dispute()), (Verdict::Vague, true));
            rig.with(|cx| ctl.next(cx)).unwrap();
            let hard = rig.with(|cx| ctl.answer(cx, QUORUM, None, 20_000)).unwrap().closed.unwrap();
            assert_eq!((hard.record.rating, ctl.disputed_question().is_some()), (Rating::Hard, true));
            let (events, episodes, reviews) = (rig.store.events(rig.course.id).unwrap().len(), ctl.summary.episodes, rig.store.cached_reviews(rig.course.id).unwrap());

            // The model cannot be reached: nothing recorded, and it can be asked for again.
            assert!(matches!(rig.without_model(|cx| ctl.dispute(cx, None)), Err(StudyError::Model(_))));
            assert!(ctl.can_dispute());

            let outcome = rig.with(|cx| ctl.dispute(&mut Cx { llm: &marker, clock: &mut *cx.clock, ..*cx }, Some("I said they overlap"))).unwrap();
            assert!(!ctl.can_dispute(), "an answer is looked at again once");
            assert!(rig.with(|cx| ctl.dispute(cx, None)).is_err());
            let log = rig.store.events(rig.course.id).unwrap();
            let cached = rig.store.cached_reviews(rig.course.id).unwrap();
            let (_, answer, grade) = rig.store.recent_exchanges(rig.course.id, 0, 2).unwrap().remove(0);
            let grade: Value = serde_json::from_str(&grade.unwrap()).unwrap();
            assert_eq!((answer.as_str(), &grade["second_marking"]["changed"], &grade["second_marking"]["reason"]), ("They share a server", &json!(upheld), &json!("I said they overlap")));
            assert!(grade["evidence"].is_object(), "the first marking is kept beside the second");
            if upheld {
                // The first answer now counts as the pass it was: Good, not Hard, at the time it was given.
                let again = outcome.expect("the grade changed");
                let closed = again.closed.unwrap();
                assert_eq!((again.verdict, closed.record.rating, closed.record.scaffolds, closed.record.confidence), (Verdict::Pass, Rating::Good, 0, Some(4)));
                assert!(closed.record.ts < hard.record.ts && closed.level_before == 3);
                assert_eq!(log.len(), events + 1, "appended, and nothing before it touched");
                assert!(matches!(log.last().unwrap().1.kind, EventKind::Regraded { kc: 0, index: 0, .. }));
                assert_eq!((cached.len(), cached[1].0, ctl.summary.episodes), (2, reviews[1].0, episodes), "still one review for the episode");
                assert_ne!(cached[1].1, reviews[1].1);
            } else {
                assert_eq!((outcome, log.len(), &cached), (None, events, &reviews));
            }
            // Either way the log reproduces the state and the stored reviews.
            let (_, replayed, records) = replay(&rig.store, &rig.course).unwrap();
            assert_eq!((replayed == ctl.state, records.len()), (true, 2));
            crate::reports::verify(&rig.store, &rig.course).unwrap();
        }
    }

    #[test]
    fn passing_a_dependent_credits_its_prerequisites_and_practice_respects_the_graph() {
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        let slugs: Vec<&str> = rig.course.content.kcs.iter().map(|k| k.slug.as_str()).collect();
        let at = |slug: &str| slugs.iter().position(|s| *s == slug).unwrap();
        let (quorum, terms, split, commit) = (at("quorum-intersection"), at("term-numbers"), at("split-vote-prevention"), at("commit-current-term"));

        // The last component cannot be jumped to: its prerequisites come first.
        assert!(rig.with(|cx| ctl.practise(cx, commit)).is_err());
        assert!(!ctl.awaiting_answer());

        let answers = [
            (quorum, QUORUM),
            (terms, "Every message carries the sender's term, so a leader or candidate that sees a larger term steps down to follower at once."),
            (split, "Each server chooses its election timeout at random from a fixed range, so the server whose timer expires first asks for votes and wins before the others time out."),
        ];
        let mut credited = Vec::new();
        for (kc, text) in answers {
            let Step::Probe(q) = rig.with(|cx| ctl.practise(cx, kc)).unwrap() else { panic!("expected a question") };
            assert_eq!(q.kc, kc);
            let done = rig.with(|cx| ctl.answer(cx, text, None, 30_000)).unwrap();
            assert_eq!(done.verdict, Verdict::Pass, "{text}");
            credited = done.closed.unwrap().credited;
        }
        // Passing the dependent refreshed both prerequisites, by their edge weights.
        credited.sort_by_key(|c| c.0);
        assert_eq!(credited.iter().map(|c| c.0).collect::<Vec<_>>(), vec![quorum, terms]);
        assert!(ctl.state.kcs[quorum].mem_credit.is_some() && ctl.state.kcs[split].mem_credit.is_none());
    }

    #[test]
    fn placement_asks_without_feedback_and_can_be_skipped() {
        let mut rig = Rig::new(true);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a placement question") };
        assert!(q.placement && q.purpose == Purpose::Placement);
        // A placement answer always closes its one-question episode; confidence is not taken.
        let done = rig.with(|cx| ctl.give_up(cx, 2_000)).unwrap();
        assert!(done.placement && done.closed.is_some_and(|c| !c.record.recalled && c.record.confidence.is_none()));
        rig.with(|cx| ctl.next(cx)).unwrap();
        rig.with(|cx| ctl.skip_placement(cx)).unwrap();
        assert_eq!(ctl.state.mode, Mode::Tutoring);
        assert!(rig.with(|cx| ctl.skip_placement(cx)).is_err());
        let (_, replayed, _) = replay(&rig.store, &rig.course).unwrap();
        assert_eq!(replayed, ctl.state);
    }

    #[test]
    fn the_question_after_a_placement_answer_is_foreseen_whichever_way_the_answer_goes() {
        for knows in [true, false] {
            let mut rig = Rig::new(true);
            let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
            let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a placement question") };

            // Looking ahead records nothing and leaves the state as it was.
            let (events, state) = (rig.store.events(rig.course.id).unwrap().len(), ctl.state.clone());
            let plans = ctl.foresee(&rig.store, &rig.course, rig.clock).unwrap();
            assert!((1..=2).contains(&plans.len()) && plans.iter().all(|p| p.kc != q.kc), "{plans:?}");
            assert_eq!((rig.store.events(rig.course.id).unwrap().len(), &ctl.state), (events, &state));

            if knows {
                let full = rig.course.content.kcs[q.kc].rubric.iter().map(|r| r.point.as_str()).collect::<Vec<_>>().join(" ");
                assert_eq!(rig.with(|cx| ctl.answer(cx, &full, None, 30_000)).unwrap().verdict, Verdict::Pass);
            } else {
                rig.with(|cx| ctl.give_up(cx, 2_000)).unwrap();
            }
            // The question that follows is one of those, so it is asked without the model.
            ctl.ahead = Some(Arc::new(Written(plans.clone())));
            let mut tick = || rig.clock + 40_000;
            let next = ctl.next(&mut Cx { store: &rig.store, course: &rig.course, llm: &Down, clock: &mut tick }).unwrap();
            let Step::Probe(next) = next else { panic!("expected the next placement question") };
            assert!(next.placement && next.question.starts_with("Written ahead"), "knows {knows}: {next:?}");
            assert!(plans.iter().any(|p| p.kc == next.kc && p.kind == next.probe));
        }
    }

    #[test]
    fn a_pick_is_marked_without_a_model_and_a_wrong_one_is_followed_at_once() {
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        ctl.choices = true;
        let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a question") };
        let choices = offered(&ctl);
        assert_eq!((q.options.len(), &q.options), (4, &choices.options));

        // Something that is not on offer is refused, and the question still waits.
        assert!(rig.without_model(|cx| ctl.choose(cx, 4, None, 3_000)).is_err());
        assert!(ctl.awaiting_answer());

        // The right one passes. However quickly it was picked it is not Easy:
        // a pick shows the answer was recognised, not the reasoning behind it.
        let done = rig.without_model(|cx| ctl.choose(cx, choices.correct, Some(5), 3_000)).unwrap();
        assert_eq!((done.verdict, done.hits.clone(), done.misconception), (Verdict::Pass, vec![0, 1], None));
        let closed = done.closed.expect("a pass closes the episode");
        assert_eq!((closed.record.rating, closed.record.recalled, closed.record.level_after), (Rating::Good, true, 3));

        // A review. What follows a wrong pick is known before anything is picked.
        rig.clock += 3 * 86_400_000;
        let Step::Probe(review) = rig.with(|cx| ctl.practise(cx, 0)).unwrap() else { panic!("expected a review") };
        assert_eq!((review.purpose, review.options.len()), (Purpose::Review, 4));
        let plans = ctl.foresee(&rig.store, &rig.course, rig.clock).unwrap();
        let missing = rig.course.content.kcs[0].rubric.iter().map(|item| item.point.clone()).collect();
        assert_eq!(plans.iter().map(|p| (p.kc, p.narrower, p.missing.clone(), p.choices)).collect::<Vec<_>>(), vec![(0, true, missing, true)]);

        // The wrong answer a listed misconception leads to shows that misconception.
        let choices = offered(&ctl);
        let belief = choices.misconceptions.iter().position(|m| *m == Some(0)).expect("one option is the misconception");
        let wrong = rig.without_model(|cx| ctl.choose(cx, belief, None, 9_000)).unwrap();
        assert_eq!((wrong.verdict, wrong.hits.clone(), wrong.misconception, wrong.closed.is_none()), (Verdict::Wrong, vec![], Some(0), true));
        ctl.ahead = Some(Arc::new(Written(plans)));
        let Step::Probe(narrow) = rig.without_model(|cx| ctl.next(cx)).unwrap() else { panic!("expected a narrower question") };
        assert!(narrow.depth == 1 && narrow.question.starts_with("Written ahead"), "{narrow:?}");

        // A question that came without options is answered in writing.
        assert!(narrow.options.is_empty());
        let refused = rig.without_model(|cx| ctl.choose(cx, 0, None, 1_000)).unwrap_err();
        assert!(refused.to_string().contains("no options"), "{refused}");
        let done = rig.with(|cx| ctl.answer(cx, QUORUM, None, 20_000)).unwrap();
        let closed = done.closed.expect("the follow-up closes the episode");
        assert_eq!((closed.record.rating, closed.record.misconception), (Rating::Again, Some(0)));
        assert!(ctl.state.kcs[0].misconceptions.contains(&0));

        // The log says which answers were picked and from how many, and reproduces the state.
        let picked: Vec<u8> = rig.store.events(rig.course.id).unwrap().into_iter().filter_map(|e| match e.1.kind {
            EventKind::AttemptGraded { attempt, .. } => Some(attempt.options),
            _ => None,
        }).collect();
        assert_eq!(picked, vec![4, 4, 0]);
        let exchanges = rig.store.recent_exchanges(rig.course.id, 0, 3).unwrap();
        assert_eq!(exchanges[1].1, choices.options[belief], "the transcript keeps the words of the option picked");
        let (_, replayed, records) = replay(&rig.store, &rig.course).unwrap();
        assert_eq!((replayed == ctl.state, records.len()), (true, 2));
    }

    #[test]
    fn a_placement_pick_is_foreseen_each_way_and_counts_for_less_than_a_written_answer() {
        for way in ["right", "wrong", "does not know"] {
            let mut rig = Rig::new(true);
            let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
            ctl.choices = true;
            let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a placement question") };
            assert!(q.placement && q.options.len() == 4);
            let plans = ctl.foresee(&rig.store, &rig.course, rig.clock).unwrap();
            assert!((1..=3).contains(&plans.len()) && plans.iter().all(|p| p.kc != q.kc && p.choices), "{plans:?}");

            let correct = offered(&ctl).correct;
            let placed = match way {
                "right" => rig.without_model(|cx| ctl.choose(cx, correct, Some(5), 6_000)).map(|a| (a.placement, a.closed)),
                "wrong" => rig.without_model(|cx| ctl.choose(cx, (correct + 1) % 4, None, 6_000)).map(|a| (a.placement, a.closed)),
                _ => rig.without_model(|cx| ctl.give_up(cx, 6_000)).map(|c| (c.placement, c.closed)),
            };
            let (placement, closed) = placed.unwrap();
            let record = closed.expect("a placement answer closes its one-question episode").record;
            assert_eq!((placement, record.recalled, record.confidence), (true, way == "right", None));

            // Whichever way it went, the next question was already being written.
            ctl.ahead = Some(Arc::new(Written(plans)));
            let Step::Probe(next) = rig.without_model(|cx| ctl.next(cx)).unwrap() else { panic!("expected the next placement question") };
            assert!(next.placement && next.question.starts_with("Written ahead"), "{way}: {next:?}");
        }

        // The right answer picked from four could have been luck, so placement
        // believes it less than the same answer written out.
        let belief = |choices: bool| {
            let mut rig = Rig::new(true);
            let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
            ctl.choices = choices;
            let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a placement question") };
            if choices {
                let correct = offered(&ctl).correct;
                rig.without_model(|cx| ctl.choose(cx, correct, None, 6_000)).unwrap();
            } else {
                let full = rig.course.content.kcs[q.kc].rubric.iter().map(|r| r.point.as_str()).collect::<Vec<_>>().join(" ");
                rig.with(|cx| ctl.answer(cx, &full, None, 30_000)).unwrap();
            }
            (q.kc, ctl.state.diag.as_ref().expect("placement goes on").marginal(q.kc))
        };
        let (picked, written) = (belief(true), belief(false));
        assert!(picked.0 == written.0 && picked.1 > 0.5 && picked.1 < written.1, "{picked:?} {written:?}");
    }

    #[test]
    fn outside_placement_only_a_question_that_is_certain_is_foreseen() {
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a question") };
        // What follows this answer depends on how it is marked, and marking is shown first.
        assert_eq!(ctl.foresee(&rig.store, &rig.course, rig.clock).unwrap(), vec![]);

        // Once the source is on screen, the retest is certain.
        rig.with(|cx| ctl.give_up(cx, 4_000)).unwrap();
        assert_eq!(rig.with(|cx| ctl.next(cx)).unwrap(), Step::Tell { kc: q.kc, abandoned: None });
        let plans = ctl.foresee(&rig.store, &rig.course, rig.clock).unwrap();
        assert_eq!(plans.iter().map(|p| (p.kc, p.retest, p.narrower)).collect::<Vec<_>>(), vec![(q.kc, true, false)]);
        ctl.ahead = Some(Arc::new(Written(plans)));
        let Step::Probe(retest) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected the retest") };
        assert!(retest.after_reveal && retest.question.starts_with("Written ahead"));

        // And once an episode has closed, so is the question that opens the next one.
        ctl.ahead = None;
        assert!(rig.with(|cx| ctl.answer(cx, QUORUM, None, 30_000)).unwrap().closed.is_some());
        let plans = ctl.foresee(&rig.store, &rig.course, rig.clock).unwrap();
        assert_eq!(plans.len(), 1);
        let Step::Probe(next) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a question") };
        assert_eq!((next.kc, next.probe, next.depth), (plans[0].kc, plans[0].kind, 0));
    }

    #[test]
    fn setting_a_component_aside_drops_its_waiting_question_and_is_recorded_once() {
        let mut rig = Rig::new(false);
        let mut ctl = Controller::open(&rig.store, &rig.course).unwrap();
        let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a question") };
        assert_eq!(q.kc, 0);

        // Nothing was answered, so no episode closes.
        assert!(rig.with(|cx| ctl.replan(cx, &[0, 0])).unwrap().is_none());
        assert!(!ctl.awaiting_answer() && ctl.state.kcs[0].aside && ctl.state.episode.is_none());
        let recorded = rig.store.events(rig.course.id).unwrap().len();
        // The plan it already has is not recorded again.
        rig.with(|cx| ctl.replan(cx, &[0])).unwrap();
        assert_eq!(rig.store.events(rig.course.id).unwrap().len(), recorded);

        let Step::Probe(q) = rig.with(|cx| ctl.next(cx)).unwrap() else { panic!("expected a question") };
        assert_ne!(q.kc, 0, "what is set aside is not asked about");
        assert_eq!(Controller::open(&rig.store, &rig.course).unwrap().state, ctl.state, "the plan is in the log");

        // A plan with nothing in it is refused and leaves the log alone.
        let recorded = rig.store.events(rig.course.id).unwrap().len();
        assert!(rig.with(|cx| ctl.replan(cx, &[0, 1, 2, 3, 4, 5])).is_err());
        assert_eq!(rig.store.events(rig.course.id).unwrap().len(), recorded);
        // Brought back, it is the next new thing again.
        rig.with(|cx| ctl.replan(cx, &[])).unwrap();
        assert!(ctl.state.kcs.iter().all(|k| !k.aside));
    }
}
