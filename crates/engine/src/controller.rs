//! One study session, driven by whoever is showing it. The controller owns no
//! decisions: the engine says what to do, the roles produce and judge text,
//! and every state change is an appended event. It never blocks on input; the
//! caller asks for the next step, shows it, and reports what the learner did.

use crate::Res;
use crate::guards;
use crate::llm::{Llm, LlmError};
use crate::roles::{self, ProbeCtx};
use crate::store::{Course, Store};
use meno_core::evidence::Verdict;
use meno_core::memory::Mem;
use meno_core::state::Mode;
use meno_core::{Action, Attempt, Engine, Event, EventKind, Kc, KcGraph, ProbeKind, Purpose, ReviewRecord, State, Ts};

/// A review due this soon is waited for instead of ending the sitting.
pub const SHORT_WAIT_MS: i64 = 10 * 60_000;

pub fn engine_for(course: &Course) -> Res<Engine> {
    let graph = KcGraph::new(course.content.kcs.len(), &course.content.edges).map_err(|e| format!("stored course graph is invalid: {e}"))?;
    Ok(Engine::new(graph, course.cfg.clone()))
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
    pub rubric_points: usize,
    pub misconception: Option<u16>,
    pub placement: bool,
    pub closed: Option<Closed>,
    /// This answer settled placement.
    pub placement_finished: bool,
}

/// The learner said they do not know.
#[derive(Clone, Debug, PartialEq)]
pub struct Conceded {
    pub kc: Kc,
    pub placement: bool,
    pub closed: Option<Closed>,
    pub placement_finished: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Pending {
    kc: Kc,
    /// The probe event, which keys the transcript row.
    seq: i64,
    question: String,
    placement: bool,
}

pub struct Controller {
    pub engine: Engine,
    pub state: State,
    /// Rubric points the last answer on a KC showed, for narrowing.
    last_hits: Option<(Kc, Vec<usize>)>,
    pending: Option<Pending>,
    pub summary: Summary,
}

impl Controller {
    pub fn open(store: &Store, course: &Course) -> Res<Self> {
        let (engine, state, _) = replay(store, course)?;
        Ok(Self { engine, state, last_hits: None, pending: None, summary: Summary::default() })
    }

    /// A question has been shown and not yet answered.
    pub fn awaiting_answer(&self) -> bool {
        self.pending.is_some()
    }

    /// Apply an event and, only if the engine accepts it, append it.
    fn record(&mut self, cx: &mut Cx, kind: EventKind) -> Res<(i64, Option<Closed>)> {
        let ev = Event { ts: (cx.clock)(), kind };
        let before: Vec<(u8, Option<Mem>)> = self.state.kcs.iter().map(|k| (k.level, k.mem_credit)).collect();
        let closed = self.engine.apply(&mut self.state, &ev)?;
        let seq = cx.store.append(cx.course.id, &ev)?;
        let Some(record) = closed else { return Ok((seq, None)) };
        cx.store.cache_review(cx.course.id, seq, &record)?;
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

    fn ask(&mut self, cx: &mut Cx, kc: Kc, kind: ProbeKind, depth: u8) -> Res<Result<roles::Probe, LlmError>> {
        let content = &cx.course.content.kcs[kc];
        let st = &self.state.kcs[kc];
        let prior = cx.store.prior_questions(cx.course.id, kc)?;
        let told = self.state.episode.as_ref().is_some_and(|ep| ep.kc == kc && ep.told);
        let narrower = depth > 0 && !told;
        let shown: &[usize] = match &self.last_hits {
            Some((k, hits)) if *k == kc && narrower => hits,
            _ => &[],
        };
        let missing: Vec<&str> = if narrower {
            content.rubric.iter().enumerate().filter(|(i, _)| !shown.contains(i)).map(|(_, r)| r.point.as_str()).collect()
        } else {
            Vec::new()
        };
        let now = (cx.clock)();
        let ctx = ProbeCtx {
            kc: content,
            chunks: &cx.course.content.chunks,
            kind,
            prerequisites: self.engine.graph.parents(kc).iter().map(|&(p, _)| cx.course.content.kcs[p].statement.as_str()).collect(),
            active_misconceptions: st.misconceptions.iter().filter_map(|&m| content.misconceptions.get(m as usize)).map(|m| m.id.as_str()).collect(),
            narrower,
            missing,
            retest: told,
            level: st.level,
            stability_days: st.mem.as_ref().map(|m| m.s),
            retrievability: self.state.retrievability(kc, now),
            lapses: st.lapses,
            prior: &prior,
        };
        Ok(roles::probe(cx.llm, &ctx))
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
                // A model that cannot be reached leaves the log untouched.
                let asked = self.ask(cx, kc, probe, depth)?.map_err(StudyError::Model)?;
                self.summary.rejected_probes += usize::from(!asked.rejected.is_empty());
                self.summary.fallback_probes += usize::from(asked.fallback);
                let placement = self.state.mode == Mode::Placement;
                let (seq, abandoned) = self.record(cx, EventKind::ProbeIssued { kc, probe, depth })?;
                cx.store.save_transcript(cx.course.id, seq, kc, &asked.question, None, None)?;
                self.summary.questions += 1;
                let after_reveal = self.state.episode.as_ref().is_some_and(|ep| ep.told);
                self.pending = Some(Pending { kc, seq, question: asked.question.clone(), placement });
                Ok(Step::Probe(Asked { kc, probe, depth, purpose, question: asked.question, fallback: asked.fallback, placement, after_reveal, abandoned }))
            }
        }
    }

    /// What the engine wants done now, carried out as far as it can be
    /// without the learner: a question is written and issued, a reveal is
    /// recorded.
    pub fn next(&mut self, cx: &mut Cx) -> Result<Step, StudyError> {
        let now = (cx.clock)();
        let action = self.engine.next_action(&self.state, now);
        self.act(cx, action, now)
    }

    /// The learner asked for `kc` out of turn. The engine may refuse.
    pub fn practise(&mut self, cx: &mut Cx, kc: Kc) -> Result<Step, StudyError> {
        let now = (cx.clock)();
        let action = self.engine.practise(&self.state, kc)?;
        self.act(cx, action, now)
    }

    /// Grade the answer to the waiting question. If the grader cannot be
    /// reached nothing is recorded and the question stays waiting, so the
    /// same answer can be sent again.
    pub fn answer(&mut self, cx: &mut Cx, answer: &str, confidence: Option<u8>, latency_ms: u32) -> Result<Attempted, StudyError> {
        let p = self.pending.clone().ok_or("no question is waiting for an answer")?;
        let content = &cx.course.content.kcs[p.kc];
        let pass = self.engine.cfg.rating.pass_completeness;
        let (graded, raw) = roles::grade(cx.llm, &p.question, answer, content, &cx.course.content.chunks, pass).map_err(StudyError::Model)?;
        self.summary.overclaims += usize::from(graded.overclaimed);
        let verdict = graded.evidence.verdict(&self.engine.cfg.rating);
        let log = serde_json::json!({ "evidence": graded.evidence, "hits": graded.hits, "struck": graded.notes, "grader": raw });
        cx.store.save_transcript(cx.course.id, p.seq, p.kc, &p.question, Some(answer), Some(&log.to_string()))?;
        // Placement asks for no self-assessment, and none is taken.
        let confidence = confidence.filter(|c| !p.placement && (1..=5).contains(c));
        let attempt = Attempt { evidence: graded.evidence.clone(), latency_ms, answer_chars: answer.chars().count() as u32, confidence };
        let (_, closed) = self.record(cx, EventKind::AttemptGraded { kc: p.kc, attempt })?;
        self.last_hits = Some((p.kc, graded.hits.clone()));
        self.pending = None;
        Ok(Attempted {
            kc: p.kc,
            verdict,
            hits: graded.hits,
            rubric_points: content.rubric.len(),
            misconception: graded.evidence.misconception,
            placement: p.placement,
            closed,
            placement_finished: self.placement_just_ended(p.placement),
        })
    }

    /// "I don't know." Leads to the source, or, where no reveal is on offer
    /// (placement, or the source was already shown), counts as a miss.
    pub fn give_up(&mut self, cx: &mut Cx, latency_ms: u32) -> Result<Conceded, StudyError> {
        let p = self.pending.clone().ok_or("no question is waiting for an answer")?;
        cx.store.save_transcript(cx.course.id, p.seq, p.kc, &p.question, Some(""), Some("gave_up"))?;
        let told = self.state.episode.as_ref().is_some_and(|ep| ep.told);
        let closed = if p.placement || told {
            let attempt = Attempt { evidence: guards::no_answer(), latency_ms, answer_chars: 0, confidence: None };
            self.record(cx, EventKind::AttemptGraded { kc: p.kc, attempt })?.1
        } else {
            self.record(cx, EventKind::GaveUp { kc: p.kc })?.1
        };
        self.pending = None;
        Ok(Conceded { kc: p.kc, placement: p.placement, closed, placement_finished: self.placement_just_ended(p.placement) })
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
        assert_eq!((done.verdict, done.hits.clone(), done.rubric_points), (Verdict::Pass, vec![0, 1], 2));
        let closed = done.closed.expect("the retest closes the episode");
        assert_eq!((closed.record.rating, closed.record.told, closed.level_before, closed.record.level_after), (Rating::Again, true, 0, 1));
        assert!(closed.credited.is_empty());
        assert_eq!((ctl.summary.questions, ctl.summary.episodes), (2, 1));

        // What was written reproduces the controller's state.
        let (_, replayed, records) = replay(&rig.store, &rig.course).unwrap();
        assert_eq!(replayed, ctl.state);
        assert_eq!(records.len(), 1);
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
        struct Down;
        impl Llm for Down {
            fn complete(&self, _: &crate::llm::Request) -> Result<serde_json::Value, LlmError> {
                Err(LlmError::Http("connection refused".into()))
            }
            fn describe(&self) -> String {
                "down".into()
            }
        }
        let before = rig.store.events(rig.course.id).unwrap().len();
        let mut tick = || 0;
        let failed = ctl.answer(&mut Cx { store: &rig.store, course: &rig.course, llm: &Down, clock: &mut tick }, QUORUM, None, 1_000);
        assert!(matches!(failed, Err(StudyError::Model(_))));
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
}
