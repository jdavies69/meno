//! The reducer. Learner state is a pure fold over the event log.

use crate::diagnostic::{DiagCfg, Diagnostic};
use crate::evidence::{Attempt, Outcome, ProbeKind, RatingCfg, Verdict, rate};
use crate::graph::{Kc, KcGraph};
use crate::memory::{Mem, MemoryModel, Rating, Ts, days_between};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineCfg {
    /// Review when predicted recall has fallen to this.
    pub target_r: f32,
    pub rating: RatingCfg,
    /// Narrower probes allowed before the source is shown.
    pub max_narrow: u8,
    /// The same, on first exposure to a KC. New material cannot always be
    /// derived, so one attempt is asked for and then the source is shown.
    pub max_narrow_intro: u8,
    /// A pass this soon after the answer was revealed is not unprompted recall.
    pub unprompted_gap_ms: i64,
    /// Do not ask about the same KC again sooner than this.
    pub min_repeat_gap_ms: i64,
    /// Credit prerequisites when a dependent KC is passed.
    pub fire: bool,
    /// Prior probability that implicit credit is real for this learner and
    /// this graph. The edge weights are a model's proposal, so the engine keeps
    /// a second memory state per KC without the credit and lets review
    /// outcomes decide between the two.
    pub fire_prior: f32,
    /// Walk back through prerequisites after a failure.
    pub remediation: bool,
    pub max_remediation_depth: u8,
    pub suspects_per_failure: usize,
    pub suspicion_floor: f32,
    /// When placement says a KC is unknown, show the source first and then
    /// test, instead of asking a cold question that placement already answered.
    pub tell_first_when_unknown: bool,
    /// Introduce new material alongside reviews while this many or fewer are due.
    pub new_gate: usize,
    pub mastery_level: u8,
    pub diag: DiagCfg,
    pub seed: u64,
}

impl Default for EngineCfg {
    fn default() -> Self {
        Self {
            target_r: 0.9,
            rating: RatingCfg::default(),
            max_narrow: 2,
            max_narrow_intro: 0,
            unprompted_gap_ms: 600_000,
            min_repeat_gap_ms: 60_000,
            fire: true,
            fire_prior: 0.5,
            remediation: true,
            max_remediation_depth: 3,
            suspects_per_failure: 2,
            suspicion_floor: 0.08,
            tell_first_when_unknown: true,
            new_gate: 3,
            mastery_level: 4,
            diag: DiagCfg::default(),
            seed: 0x5EED,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    /// A question was shown. Depth 0 opens an episode.
    ProbeIssued { kc: Kc, probe: ProbeKind, depth: u8 },
    AttemptGraded { kc: Kc, attempt: Attempt },
    /// The learner said they do not know, or asked to be told. Skips any
    /// remaining narrower probes.
    GaveUp { kc: Kc },
    /// The cited source span was shown.
    Told { kc: Kc },
    DiagSkipped,
    ParamsSet { params: Vec<f32> },
    /// An answer in the latest episode was marked a second time and found to
    /// pass. `attempt` takes the place of the episode's attempt `index`, and
    /// the episode closes there: whatever followed that answer in the episode
    /// no longer counts. The first marking stays in the log.
    Regraded { kc: Kc, index: usize, attempt: Attempt },
    /// Material was added to the course. It had `kcs` components before, and
    /// the new ones follow them, so every earlier event still names what it
    /// named. Placement, if it was running, ends here with what it had found:
    /// it was measuring the course as it was.
    Grew { kcs: usize },
    /// The plan changed. The components in `aside` are out of it and every
    /// other one is in: nothing is asked about a component that is set aside,
    /// and it is not counted. What was learned about it stays, and it comes
    /// back by leaving it out of a later plan.
    Planned { aside: Vec<Kc> },
    StudyGoal { exam: bool },
    /// The learner holds a component in another course that matches `kc`:
    /// there it stood at `level`, tested directly, with predicted recall
    /// `recall` at the time. Placement, while it is running, takes this as
    /// weak evidence that `kc` is known. It gives no level and no review: the
    /// component is still asked about, or inferred and then checked, like any
    /// other. Outside placement it changes nothing.
    Carried { kc: Kc, level: u8, recall: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub ts: Ts,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct KcState {
    /// The inactive goal keeps its own level. Review timing is shared.
    pub other_level: u8,
    pub exam_streak: u8,
    /// Memory from explicit reviews only.
    pub mem: Option<Mem>,
    /// Memory if every implicit repetition counted in full.
    pub mem_credit: Option<Mem>,
    /// 0 unaware, 1 heard of it, 2 can follow along, 3 can do with help,
    /// 4 can do independently, 5 can teach it.
    pub level: u8,
    /// Passes since the last lapse.
    pub checks: u32,
    /// Of those, passes that were unprompted recall.
    pub unprompted: u32,
    pub edge_pass: bool,
    pub explain_pass: bool,
    /// Placed as known by inference and not yet tested directly.
    pub inferred: bool,
    /// Placement was told the learner holds a matching component in another course.
    pub carried: bool,
    /// Placement posterior, kept for display.
    pub belief: Option<f32>,
    pub told_at: Option<Ts>,
    /// Derived only. If the clock went back after a reveal, require the
    /// normal gap starting at the first subsequent probe on that clock.
    #[serde(skip)]
    pub reveal_restart: Option<Ts>,
    pub last_explicit: Option<Ts>,
    pub episodes: u32,
    pub lapses: u32,
    pub misconceptions: BTreeSet<u16>,
    /// Out of the plan: not asked about and not counted.
    pub aside: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaiting {
    Answer,
    Narrower,
    Tell,
    Retest,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    pub kc: Kc,
    pub probe: ProbeKind,
    pub started: Ts,
    pub predicted_r: Option<f64>,
    /// The two hypotheses' predictions, when they differ.
    pub predicted_split: Option<(f64, f64)>,
    pub elapsed_days: f64,
    pub attempts: Vec<Attempt>,
    pub depth: u8,
    pub told: bool,
    /// The learner gave up before the source was shown.
    pub gave_up: bool,
    pub awaiting: Awaiting,
    pub placement: bool,
    pub remedial: bool,
    pub intro: bool,
}

/// A pending walk back from a failed KC through its suspect prerequisites.
#[derive(Clone, Debug, PartialEq)]
pub struct Remedy {
    pub origin: Kc,
    pub suspects: Vec<Kc>,
    pub depth: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Placement,
    Tutoring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Placement,
    Introduce,
    Review,
    Remediate,
}

/// One closed episode: the unit of calibration and of FSRS optimisation.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ReviewRecord {
    pub kc: Kc,
    pub ts: Ts,
    pub purpose: Purpose,
    pub probe: ProbeKind,
    pub rating: Rating,
    pub recalled: bool,
    /// Model's prediction when the first probe was issued. `None` on first exposure.
    pub predicted_r: Option<f64>,
    /// Predictions without and with implicit credit, when they differ.
    pub predicted_split: Option<(f64, f64)>,
    pub elapsed_days: f64,
    pub scaffolds: u8,
    pub told: bool,
    pub latency_ms: u32,
    pub confidence: Option<u8>,
    pub misconception: Option<u16>,
    pub level_after: u8,
}

/// The state as it stood when an answer was about to be marked.
#[derive(Clone, Debug, PartialEq)]
pub struct Checkpoint {
    pub state: Box<State>,
    pub ts: Ts,
}

#[derive(Clone, Debug)]
pub struct State {
    pub exam: bool,
    pub model: MemoryModel,
    pub kcs: Vec<KcState>,
    pub mode: Mode,
    pub diag: Option<Diagnostic>,
    pub episode: Option<Episode>,
    pub remediation: Vec<Remedy>,
    pub last_kc: Option<Kc>,
    pub last_was_intro: bool,
    pub attempts: u64,
    /// Log posterior odds that implicit credit is real.
    pub fire_log_odds: f64,
    /// One for each answer marked in the latest episode, oldest first, so
    /// that a marking can be replaced. Emptied when another episode opens.
    pub checkpoints: Vec<Checkpoint>,
}

impl State {
    /// Posterior probability that implicit credit is real.
    pub fn fire_trust(&self) -> f64 {
        1.0 / (1.0 + (-self.fire_log_odds).exp())
    }

    /// Predicted recall of `kc` at `now`: the two hypotheses averaged by how
    /// well each has predicted this learner so far.
    pub fn retrievability(&self, kc: Kc, now: Ts) -> Option<f64> {
        let st = &self.kcs[kc];
        let plain = self.model.retrievability(st.mem.as_ref()?, now);
        Some(match &st.mem_credit {
            Some(c) => {
                let k = self.fire_trust();
                (1.0 - k) * plain + k * self.model.retrievability(c, now)
            }
            None => plain,
        })
    }

    /// Recall for a due review. The forward curve and its f32 inverse can
    /// disagree at the displayed millisecond. Always honor a reached deadline.
    pub fn due_recall(&self, kc: Kc, now: Ts, target: f32) -> Option<f64> {
        let r = self.retrievability(kc, now)?;
        if r <= f64::from(target) {
            return Some(r);
        }
        // Credit can delay the deadline. Skip the blended search until the
        // earliest possible deadline, just as in due_at.
        let st = &self.kcs[kc];
        let earliest = self.model.due_at(st.mem.as_ref()?, target);
        (now >= earliest && (st.mem_credit.is_none() || self.due_at(kc, target)? <= now)).then_some(r)
    }

    /// When predicted recall of `kc` falls to `target`.
    pub fn due_at(&self, kc: Kc, target: f32) -> Option<Ts> {
        let st = &self.kcs[kc];
        let mut lo = self.model.due_at(st.mem.as_ref()?, target);
        let Some(c) = &st.mem_credit else { return Some(lo) };
        let mut hi = self.model.due_at(c, target).max(lo);
        // The average crosses the target somewhere between the two.
        for _ in 0..24 {
            let mid = lo + (hi - lo) / 2;
            if self.retrievability(kc, mid).is_some_and(|r| r > f64::from(target)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some(hi)
    }
}

impl PartialEq for State {
    fn eq(&self, o: &Self) -> bool {
        self.model.params() == o.model.params()
            && self.exam == o.exam
            && self.kcs == o.kcs
            && self.mode == o.mode
            && self.diag == o.diag
            && self.episode == o.episode
            && self.remediation == o.remediation
            && self.last_kc == o.last_kc
            && self.last_was_intro == o.last_was_intro
            && self.attempts == o.attempts
            && self.fire_log_odds == o.fire_log_odds
            && self.checkpoints == o.checkpoints
    }
}

#[derive(Debug, PartialEq)]
pub enum ApplyError {
    UnknownKc(Kc),
    NoOpenEpisode,
    WrongKc { open: Kc, got: Kc },
    NotAwaiting { expected: &'static str },
    BadParams(String),
    /// The log says the course grew from a size it did not have.
    WrongSize { had: usize, said: usize },
    /// A plan that sets every component aside leaves nothing to study.
    EmptyPlan,
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKc(k) => write!(f, "event names KC {k}, which is not in the course"),
            Self::NoOpenEpisode => write!(f, "event needs an open episode and there is none"),
            Self::WrongKc { open, got } => write!(f, "episode is open on KC {open}, event is for KC {got}"),
            Self::NotAwaiting { expected } => write!(f, "episode is not waiting for {expected}"),
            Self::BadParams(e) => write!(f, "{e}"),
            Self::WrongSize { had, said } => write!(f, "the course is recorded as growing from {said} components when it had {had}"),
            Self::EmptyPlan => write!(f, "a course needs at least one component left in it"),
        }
    }
}

impl std::error::Error for ApplyError {}

#[derive(Clone, Debug)]
pub struct Engine {
    pub graph: KcGraph,
    pub cfg: EngineCfg,
    /// The components that are procedures. They are also asked to be carried
    /// out on a concrete case. Only the choice of question looks at this: the
    /// kind asked is in the log, so replay does not depend on it.
    pub procedures: BTreeSet<Kc>,
}

impl Engine {
    pub fn new(graph: KcGraph, cfg: EngineCfg) -> Self {
        Self { graph, cfg, procedures: BTreeSet::new() }
    }

    pub fn with_procedures(mut self, procedures: impl IntoIterator<Item = Kc>) -> Self {
        self.procedures = procedures.into_iter().collect();
        self
    }

    pub fn initial_state(&self, params: &[f32]) -> Result<State, String> {
        let placement = self.cfg.diag.enabled && !self.graph.is_empty();
        Ok(State {
            exam: false,
            model: MemoryModel::new(params)?,
            kcs: vec![KcState::default(); self.graph.len()],
            mode: if placement { Mode::Placement } else { Mode::Tutoring },
            diag: placement.then(|| Diagnostic::new(&self.graph, &self.cfg.diag, self.cfg.seed)),
            episode: None,
            remediation: Vec::new(),
            last_kc: None,
            last_was_intro: false,
            attempts: 0,
            fire_log_odds: {
                let p = f64::from(self.cfg.fire_prior.clamp(0.01, 0.99));
                (p / (1.0 - p)).ln()
            },
            checkpoints: Vec::new(),
        })
    }

    /// The engine for the course as it was when it had only its first `kcs`
    /// components.
    fn as_it_was(&self, kcs: usize) -> Self {
        Self { graph: self.graph.prefix(kcs), cfg: self.cfg.clone(), procedures: self.procedures.clone() }
    }

    /// Fold a whole log. The result depends on nothing but the arguments.
    ///
    /// A course that has grown is replayed as it was at each point: events
    /// before a [`EventKind::Grew`] are applied to the graph of that time.
    pub fn replay(&self, params: &[f32], events: &[Event]) -> Result<(State, Vec<ReviewRecord>), String> {
        let (state, indexed) = self.replay_indexed(params, events)?;
        Ok((state, indexed.into_iter().map(|(_, record)| record).collect()))
    }

    /// Include closing event offsets so restored histories can rebuild their review cache.
    pub fn replay_indexed(&self, params: &[f32], events: &[Event]) -> Result<(State, Vec<(usize, ReviewRecord)>), String> {
        self.fold_indexed(params, events, true)
    }

    /// Only for verifying pre-fix caches. Never use for current progress.
    pub fn legacy_clock_reviews(&self, params: &[f32], events: &[Event]) -> Result<Vec<ReviewRecord>, String> {
        let (_, rows) = self.fold_indexed(params, events, false)?;
        Ok(rows.into_iter().map(|(_, r)| r).collect())
    }

    fn fold_indexed(&self, params: &[f32], events: &[Event], restart_gap: bool) -> Result<(State, Vec<(usize, ReviewRecord)>), String> {
        let mut sizes = events.iter().filter_map(|ev| match ev.kind {
            EventKind::Grew { kcs } => Some(kcs),
            _ => None,
        });
        let stage = |size: Option<usize>| size.map_or_else(|| self.clone(), |kcs| self.as_it_was(kcs.min(self.graph.len())));
        let mut engine = stage(sizes.next());
        let mut state = engine.initial_state(params)?;
        let mut records = Vec::new();
        for (i, ev) in events.iter().enumerate() {
            // Older logs can contain two consecutive issuances of the same
            // unanswered follow-up. The second leaves the episode unchanged.
            if matches!(ev.kind, EventKind::ProbeIssued { depth, .. } if depth > 0)
                && i > 0
                && events[i - 1].kind == ev.kind
            {
                continue;
            }
            if matches!(ev.kind, EventKind::Grew { .. }) {
                engine = stage(sizes.next());
            }
            let supersedes = Self::supersedes(&state, ev);
            match engine.apply_clock(&mut state, ev, restart_gap) {
                Ok(Some(r)) => {
                    if supersedes {
                        records.pop();
                    }
                    records.push((i, r));
                }
                Ok(None) => {}
                Err(e) => return Err(format!("event {i}: {e}")),
            }
        }
        Ok((state, records))
    }

    /// Whether the record `ev` produces takes the place of the last one
    /// produced: a second marking of an episode that had already closed.
    pub fn supersedes(state: &State, ev: &Event) -> bool {
        matches!(ev.kind, EventKind::Regraded { .. }) && state.episode.is_none()
    }

    /// Apply one event. Returns the review record if the event closed an episode.
    pub fn apply(&self, state: &mut State, ev: &Event) -> Result<Option<ReviewRecord>, ApplyError> {
        self.apply_clock(state, ev, true)
    }

    fn apply_clock(&self, state: &mut State, ev: &Event, restart_gap: bool) -> Result<Option<ReviewRecord>, ApplyError> {
        let check = |k: Kc| if k < self.graph.len() { Ok(()) } else { Err(ApplyError::UnknownKc(k)) };
        match &ev.kind {
            EventKind::ProbeIssued { kc, probe, depth } => {
                check(*kc)?;
                if *depth > 0 {
                    let ep = state.episode.as_mut().ok_or(ApplyError::NoOpenEpisode)?;
                    if ep.kc != *kc {
                        return Err(ApplyError::WrongKc { open: ep.kc, got: *kc });
                    }
                    if !matches!(ep.awaiting, Awaiting::Narrower | Awaiting::Retest) {
                        return Err(ApplyError::NotAwaiting { expected: "a follow-up probe" });
                    }
                    ep.depth = *depth;
                    ep.probe = *probe;
                    ep.awaiting = Awaiting::Answer;
                    return Ok(None);
                }
                // A new episode abandons whatever was open.
                let abandoned = self.close(state, ev.ts);
                state.checkpoints.clear();
                let placement = state.mode == Mode::Placement;
                let remedial = !placement
                    && state.remediation.last().is_some_and(|r| r.suspects.first() == Some(kc));
                // No prediction for a KC that was only inferred known: its
                // memory state is a placeholder, not a fitted estimate.
                let predicted_r = state.retrievability(*kc, ev.ts).filter(|_| !state.kcs[*kc].inferred);
                let st = &mut state.kcs[*kc];
                if restart_gap && st.reveal_restart.or(st.told_at).is_some_and(|t| ev.ts < t) {
                    st.reveal_restart = Some(ev.ts);
                }
                let predicted_split = match (&st.mem, &st.mem_credit) {
                    (Some(m), Some(c)) if !st.inferred => {
                        Some((state.model.retrievability(m, ev.ts), state.model.retrievability(c, ev.ts)))
                    }
                    _ => None,
                };
                state.episode = Some(Episode {
                    kc: *kc,
                    probe: *probe,
                    started: ev.ts,
                    predicted_r,
                    predicted_split,
                    elapsed_days: st.mem.as_ref().map_or(0.0, |m| days_between(m.last, ev.ts)),
                    attempts: Vec::new(),
                    depth: 0,
                    told: false,
                    gave_up: false,
                    awaiting: Awaiting::Answer,
                    placement,
                    remedial,
                    intro: !placement && st.mem.is_none(),
                });
                st.episodes += 1;
                Ok(abandoned)
            }
            EventKind::AttemptGraded { kc, attempt } => {
                check(*kc)?;
                let ep = state.episode.as_ref().ok_or(ApplyError::NoOpenEpisode)?;
                if ep.kc != *kc {
                    return Err(ApplyError::WrongKc { open: ep.kc, got: *kc });
                }
                if ep.awaiting != Awaiting::Answer {
                    return Err(ApplyError::NotAwaiting { expected: "an answer" });
                }
                // Placement gives no marks to look at again.
                if !ep.placement {
                    let earlier = std::mem::take(&mut state.checkpoints);
                    let here = Checkpoint { state: Box::new(state.clone()), ts: ev.ts };
                    state.checkpoints = earlier;
                    state.checkpoints.push(here);
                }
                Ok(self.mark(state, attempt, ev.ts))
            }
            EventKind::Regraded { kc, index, attempt } => {
                check(*kc)?;
                let at = state.checkpoints.get(*index).ok_or(ApplyError::NotAwaiting { expected: "a second marking of that answer" })?;
                match at.state.episode.as_ref() {
                    Some(ep) if ep.kc == *kc => {}
                    Some(ep) => return Err(ApplyError::WrongKc { open: ep.kc, got: *kc }),
                    None => return Err(ApplyError::NoOpenEpisode),
                }
                // A second marking that does not pass changes nothing, and is not recorded.
                if attempt.evidence.verdict(&self.cfg.rating) != Verdict::Pass {
                    return Err(ApplyError::NotAwaiting { expected: "a second marking that passes" });
                }
                let told_at = state.kcs[*kc].told_at;
                let restart = state.kcs[*kc].reveal_restart;
                let Checkpoint { state: earlier, ts } = state.checkpoints.swap_remove(*index);
                *state = *earlier;
                let record = self.mark(state, attempt, ts);
                // If the source was shown after that answer, it has still been seen.
                state.kcs[*kc].told_at = told_at;
                state.kcs[*kc].reveal_restart = restart;
                Ok(record)
            }
            EventKind::GaveUp { kc } => {
                check(*kc)?;
                let ep = state.episode.as_mut().ok_or(ApplyError::NoOpenEpisode)?;
                if ep.kc != *kc {
                    return Err(ApplyError::WrongKc { open: ep.kc, got: *kc });
                }
                if ep.awaiting != Awaiting::Answer || ep.placement || ep.told {
                    return Err(ApplyError::NotAwaiting { expected: "an answer that can be given up on" });
                }
                if state.exam {
                    state.kcs[*kc].exam_streak = 0;
                    state.kcs[*kc].level = state.kcs[*kc].level.min(3);
                }
                ep.gave_up = true;
                ep.awaiting = Awaiting::Tell;
                Ok(None)
            }
            EventKind::Told { kc } => {
                check(*kc)?;
                let continuing = state.episode.as_ref().is_some_and(|ep| ep.kc == *kc && ep.awaiting == Awaiting::Tell);
                let mut abandoned = None;
                if !continuing {
                    // Introduction by showing the source: the episode opens here
                    // and the first question is the retest.
                    if state.mode == Mode::Placement {
                        return Err(ApplyError::NotAwaiting { expected: "the source to be shown" });
                    }
                    abandoned = self.close(state, ev.ts);
                    state.checkpoints.clear();
                    let st = &mut state.kcs[*kc];
                    state.episode = Some(Episode {
                        kc: *kc,
                        probe: ProbeKind::Predict,
                        started: ev.ts,
                        predicted_r: None,
                        predicted_split: None,
                        elapsed_days: st.mem.as_ref().map_or(0.0, |m| days_between(m.last, ev.ts)),
                        attempts: Vec::new(),
                        depth: 0,
                        told: false,
                        gave_up: false,
                        awaiting: Awaiting::Tell,
                        placement: false,
                        remedial: false,
                        intro: st.mem.is_none(),
                    });
                    st.episodes += 1;
                }
                let ep = state.episode.as_mut().expect("opened above");
                ep.told = true;
                ep.awaiting = Awaiting::Retest;
                state.kcs[*kc].told_at = Some(ev.ts);
                state.kcs[*kc].reveal_restart = None;
                Ok(abandoned)
            }
            EventKind::DiagSkipped => {
                let abandoned = self.close(state, ev.ts);
                state.checkpoints.clear();
                state.mode = Mode::Tutoring;
                state.diag = None;
                Ok(abandoned)
            }
            EventKind::Grew { kcs } => {
                if *kcs != state.kcs.len() || *kcs > self.graph.len() {
                    return Err(ApplyError::WrongSize { had: state.kcs.len(), said: *kcs });
                }
                let mut abandoned = None;
                if state.mode == Mode::Placement {
                    abandoned = self.close(state, ev.ts);
                    self.finish_placement(state, ev.ts);
                }
                state.kcs.resize(self.graph.len(), KcState::default());
                // They hold the state at its old size.
                state.checkpoints.clear();
                Ok(abandoned)
            }
            EventKind::Carried { kc, level, .. } => {
                check(*kc)?;
                if state.mode == Mode::Placement && *level >= self.cfg.mastery_level
                    && let Some(d) = state.diag.as_mut()
                {
                    d.carry(&self.graph, &self.cfg.diag, *kc);
                    state.kcs[*kc].carried = true;
                    // Nothing may be left to ask.
                    if state.episode.is_none() && d.settled(&self.cfg.diag) {
                        self.finish_placement(state, ev.ts);
                    }
                }
                Ok(None)
            }
            EventKind::StudyGoal { exam } => {
                if state.exam == *exam { return Ok(None); }
                let abandoned = self.close(state, ev.ts);
                state.checkpoints.clear();
                for st in &mut state.kcs {
                    std::mem::swap(&mut st.level, &mut st.other_level);
                }
                state.exam = *exam;
                Ok(abandoned)
            }
            EventKind::Planned { aside } => {
                aside.iter().try_for_each(|&k| check(k))?;
                let out = |k: Kc| aside.contains(&k);
                if (0..state.kcs.len()).all(out) {
                    return Err(ApplyError::EmptyPlan);
                }
                for (k, st) in state.kcs.iter_mut().enumerate() {
                    st.aside = out(k);
                }
                // A question about a component that has left the plan is dropped.
                let abandoned = if state.episode.as_ref().is_some_and(|ep| out(ep.kc)) { self.close(state, ev.ts) } else { None };
                for frame in &mut state.remediation {
                    frame.suspects.retain(|&k| !out(k));
                }
                state.remediation.retain(|frame| !frame.suspects.is_empty() && !out(frame.origin));
                if let Some(d) = state.diag.as_mut() {
                    d.set_aside(aside.iter().fold(0, |mask, &k| mask | 1 << k));
                    // Placement may have been waiting only on what is now out.
                    if d.settled(&self.cfg.diag) {
                        self.finish_placement(state, ev.ts);
                    }
                }
                // They hold the plan as it was.
                state.checkpoints.clear();
                Ok(abandoned)
            }
            EventKind::ParamsSet { params } => {
                state.model = MemoryModel::new(params).map_err(ApplyError::BadParams)?;
                // Going back past this would undo it.
                state.checkpoints.clear();
                Ok(None)
            }
        }
    }

    /// Count a marked answer towards the open episode, which the caller has
    /// checked is waiting for one.
    fn mark(&self, state: &mut State, attempt: &Attempt, ts: Ts) -> Option<ReviewRecord> {
        let ep = state.episode.as_mut()?;
        ep.attempts.push(attempt.clone());
        state.attempts += 1;
        let verdict = attempt.evidence.verdict(&self.cfg.rating);
        if state.exam && !ep.placement && verdict != Verdict::Pass {
            let st = &mut state.kcs[ep.kc];
            st.exam_streak = 0;
            st.level = st.level.min(3);
        }
        if ep.placement || ep.told || verdict == Verdict::Pass {
            return self.close(state, ts);
        }
        let limit = if state.exam { 1 } else if ep.intro { self.cfg.max_narrow_intro } else { self.cfg.max_narrow };
        ep.awaiting = if ep.depth < limit { Awaiting::Narrower } else { Awaiting::Tell };
        None
    }

    /// Close the open episode, if it has at least one graded attempt.
    fn close(&self, state: &mut State, ts: Ts) -> Option<ReviewRecord> {
        let ep = state.episode.take()?;
        if ep.attempts.is_empty() {
            state.kcs[ep.kc].episodes -= 1;
            return None;
        }
        let out = rate(&ep.attempts, ep.told, &self.cfg.rating);
        let recalled = out.rating.recalled();
        let kc = ep.kc;
        let purpose = if ep.placement {
            Purpose::Placement
        } else if ep.remedial {
            Purpose::Remediate
        } else if ep.intro {
            Purpose::Introduce
        } else {
            Purpose::Review
        };

        if ep.placement {
            // Placement measures; it does not teach. A miss leaves the KC unlearned.
            if recalled {
                let st = &mut state.kcs[kc];
                st.mem = Some(state.model.review(st.mem.as_ref(), out.rating, ts));
                st.mem_credit = st.mem_credit.map(|c| state.model.review(Some(&c), out.rating, ts));
                if !state.exam { self.update_level(st, &ep, &out); }
            }
            state.kcs[kc].last_explicit = Some(ts);
            if let Some(d) = state.diag.as_mut() {
                d.observe(&self.graph, &self.cfg.diag, kc, recalled, ep.attempts[0].options);
                if d.settled(&self.cfg.diag) {
                    self.finish_placement(state, ts);
                }
            }
        } else {
            // Which hypothesis predicted this outcome better?
            if let Some((plain, credit)) = ep.predicted_split
                && (credit - plain).abs() > 0.02 {
                    let lik = |p: f64| if recalled { p.clamp(0.01, 0.99) } else { 1.0 - p.clamp(0.01, 0.99) };
                    state.fire_log_odds = (state.fire_log_odds + (lik(credit) / lik(plain)).ln()).clamp(-6.0, 6.0);
                }
            let st = &mut state.kcs[kc];
            st.mem = Some(state.model.review(st.mem.as_ref(), out.rating, ts));
            st.mem_credit = st.mem_credit.map(|c| state.model.review(Some(&c), out.rating, ts));
            st.inferred = false;
            st.last_explicit = Some(ts);
            if state.exam {
                // Follow-ups repair a miss, but never count as independent evidence.
                let first = &ep.attempts[0];
                if out.first_pass && !ep.told && first.options == 4 && first.confidence.is_none_or(|c| c > 2) {
                    st.exam_streak = (st.exam_streak + 1).min(4);
                } else {
                    st.exam_streak = 0;
                }
                if !out.first_pass { st.lapses += 1; }
                st.level = match st.exam_streak {
                    4 => 4,
                    1..=3 => 3,
                    _ => 2,
                };
            } else {
                self.update_level(st, &ep, &out);
            }
            match out.misconception {
                Some(m) => {
                    st.misconceptions.insert(m);
                }
                None if out.first_pass => st.misconceptions.clear(),
                None => {}
            }

            if self.cfg.fire && out.rating >= Rating::Good {
                for &(a, c) in self.graph.credit(kc) {
                    let st = &mut state.kcs[a];
                    if let Some(base) = st.mem_credit.or(st.mem) {
                        st.mem_credit = Some(state.model.fractional(&base, c, ts));
                    }
                }
            }
            if self.cfg.remediation {
                self.update_remediation(state, &ep, recalled, ts);
            }
        }

        state.last_kc = Some(kc);
        state.last_was_intro = ep.intro;
        let first = &ep.attempts[0];
        Some(ReviewRecord {
            kc,
            ts,
            purpose,
            probe: ep.probe,
            rating: out.rating,
            recalled,
            predicted_r: ep.predicted_r,
            predicted_split: ep.predicted_split,
            elapsed_days: ep.elapsed_days,
            scaffolds: out.scaffolds,
            told: ep.told,
            latency_ms: first.latency_ms,
            confidence: first.confidence,
            misconception: out.misconception,
            level_after: state.kcs[kc].level,
        })
    }

    fn update_level(&self, st: &mut KcState, ep: &Episode, out: &Outcome) {
        match out.rating {
            Rating::Again => {
                st.lapses += 1;
                st.level = st.level.saturating_sub(1).clamp(1, 3);
                st.checks = 0;
                st.unprompted = 0;
                st.edge_pass = false;
                st.explain_pass = false;
            }
            Rating::Hard => st.level = st.level.max((st.level + 1).min(3)),
            Rating::Good | Rating::Easy => {
                // Returning to the original clock must not bypass the real
                // reveal gap, even after a probe on a slower offline device.
                let since = st.told_at.map(|t| {
                    if ep.started < t { st.reveal_restart.unwrap_or(t) } else { t }
                });
                let recently_told = since.is_some_and(|t| ep.started.saturating_sub(t) < self.cfg.unprompted_gap_ms);
                let unprompted = out.first_pass && !recently_told;
                st.checks += 1;
                st.level = st.level.max(3);
                if unprompted {
                    st.unprompted += 1;
                    let e = &ep.attempts[0].evidence;
                    st.edge_pass |= ep.probe.is_adversarial();
                    st.explain_pass |=
                        ep.probe == ProbeKind::ExplainWhy && e.reasoning_depth >= 3 && e.completeness >= 0.9;
                }
                if st.checks >= 2 && st.unprompted >= 1 {
                    st.level = st.level.max(4);
                }
                if st.level >= 4 && st.edge_pass && st.explain_pass {
                    st.level = 5;
                }
            }
        }
    }

    fn finish_placement(&self, state: &mut State, ts: Ts) {
        let Some(d) = state.diag.take() else { return };
        for (k, st) in state.kcs.iter_mut().enumerate() {
            let belief = d.marginal(k);
            st.belief = Some(belief);
            if st.mem.is_none() && belief >= self.cfg.diag.hi {
                // Probably known, never tested: a weak state that comes due soon.
                st.mem = Some(state.model.review(None, Rating::Hard, ts));
                st.level = 2;
                st.inferred = true;
            }
        }
        state.mode = Mode::Tutoring;
    }

    /// Prerequisites of `kc` worth checking after a failure, most suspicious first.
    pub fn suspects(&self, state: &State, kc: Kc, now: Ts) -> Vec<Kc> {
        let mut scored: Vec<(Kc, f64)> = self
            .graph
            .parents(kc)
            .iter()
            // A prerequisite that is set aside is not asked about.
            .filter(|&&(p, _)| !state.kcs[p].aside)
            .map(|&(p, w)| {
                let st = &state.kcs[p];
                // An inferred KC may never have been known at all.
                let held = if st.inferred { f64::from(st.belief.unwrap_or(0.5)) } else { 1.0 };
                let forgotten = state.retrievability(p, now).map_or(1.0, |r| 1.0 - held * r);
                (p, f64::from(w.max(0.3)) * forgotten)
            })
            .filter(|&(_, s)| s >= f64::from(self.cfg.suspicion_floor))
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        scored.truncate(self.cfg.suspects_per_failure);
        scored.into_iter().map(|(p, _)| p).collect()
    }

    fn update_remediation(&self, state: &mut State, ep: &Episode, recalled: bool, ts: Ts) {
        let mut depth = 0;
        if ep.remedial
            && let Some(frame) = state.remediation.last_mut() {
                depth = frame.depth;
                frame.suspects.remove(0);
                if !recalled {
                    // The gap is on this branch; its siblings are no longer suspects.
                    frame.suspects.clear();
                }
                if frame.suspects.is_empty() {
                    state.remediation.pop();
                }
            }
        // A first exposure that ends in a passed retest is learning, not a gap.
        let learned_normally = ep.intro
            && ep.attempts.last().is_some_and(|a| a.evidence.verdict(&self.cfg.rating) == Verdict::Pass);
        if !recalled && !learned_normally && depth < self.cfg.max_remediation_depth {
            let suspects = self.suspects(state, ep.kc, ts);
            if !suspects.is_empty() {
                state.remediation.push(Remedy { origin: ep.kc, suspects, depth: depth + 1 });
            }
        }
    }

    /// Placement concluded the learner does not have this KC.
    pub fn believed_unknown(&self, state: &State, kc: Kc) -> bool {
        self.cfg.tell_first_when_unknown && state.kcs[kc].belief.is_some_and(|b| b <= self.cfg.diag.lo)
    }

    /// Whether `kc`'s prerequisites are in place for it to be introduced. A
    /// prerequisite that is set aside will not be taught, so it does not hold
    /// up what depends on it: its own prerequisites stand in for it.
    pub fn ready(&self, state: &State, kc: Kc) -> bool {
        self.graph.parents(kc).iter().all(|&(p, _)| {
            let st = &state.kcs[p];
            (st.mem.is_some() && (st.level >= 3 || st.inferred)) || (st.aside && self.ready(state, p))
        })
    }

    /// The prerequisites of `kc` that are in the plan.
    pub fn planned_parents(&self, state: &State, kc: Kc) -> Vec<Kc> {
        self.graph.parents(kc).iter().map(|&(p, _)| p).filter(|&p| !state.kcs[p].aside).collect()
    }
}
