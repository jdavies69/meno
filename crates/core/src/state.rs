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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub ts: Ts,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct KcState {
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
    /// Placement posterior, kept for display.
    pub belief: Option<f32>,
    pub told_at: Option<Ts>,
    pub last_explicit: Option<Ts>,
    pub episodes: u32,
    pub lapses: u32,
    pub misconceptions: BTreeSet<u16>,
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

#[derive(Clone, Debug)]
pub struct State {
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
            && self.kcs == o.kcs
            && self.mode == o.mode
            && self.diag == o.diag
            && self.episode == o.episode
            && self.remediation == o.remediation
            && self.last_kc == o.last_kc
            && self.last_was_intro == o.last_was_intro
            && self.attempts == o.attempts
            && self.fire_log_odds == o.fire_log_odds
    }
}

#[derive(Debug, PartialEq)]
pub enum ApplyError {
    UnknownKc(Kc),
    NoOpenEpisode,
    WrongKc { open: Kc, got: Kc },
    NotAwaiting { expected: &'static str },
    BadParams(String),
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKc(k) => write!(f, "event names KC {k}, which is not in the course"),
            Self::NoOpenEpisode => write!(f, "event needs an open episode and there is none"),
            Self::WrongKc { open, got } => write!(f, "episode is open on KC {open}, event is for KC {got}"),
            Self::NotAwaiting { expected } => write!(f, "episode is not waiting for {expected}"),
            Self::BadParams(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ApplyError {}

#[derive(Clone, Debug)]
pub struct Engine {
    pub graph: KcGraph,
    pub cfg: EngineCfg,
}

impl Engine {
    pub fn new(graph: KcGraph, cfg: EngineCfg) -> Self {
        Self { graph, cfg }
    }

    pub fn initial_state(&self, params: &[f32]) -> Result<State, String> {
        let placement = self.cfg.diag.enabled && !self.graph.is_empty();
        Ok(State {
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
        })
    }

    /// Fold a whole log. The result depends on nothing but the arguments.
    pub fn replay(&self, params: &[f32], events: &[Event]) -> Result<(State, Vec<ReviewRecord>), String> {
        let mut state = self.initial_state(params)?;
        let mut records = Vec::new();
        for (i, ev) in events.iter().enumerate() {
            match self.apply(&mut state, ev) {
                Ok(Some(r)) => records.push(r),
                Ok(None) => {}
                Err(e) => return Err(format!("event {i}: {e}")),
            }
        }
        Ok((state, records))
    }

    /// Apply one event. Returns the review record if the event closed an episode.
    pub fn apply(&self, state: &mut State, ev: &Event) -> Result<Option<ReviewRecord>, ApplyError> {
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
                let placement = state.mode == Mode::Placement;
                let remedial = !placement
                    && state.remediation.last().is_some_and(|r| r.suspects.first() == Some(kc));
                // No prediction for a KC that was only inferred known: its
                // memory state is a placeholder, not a fitted estimate.
                let predicted_r = state.retrievability(*kc, ev.ts).filter(|_| !state.kcs[*kc].inferred);
                let st = &mut state.kcs[*kc];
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
                let ep = state.episode.as_mut().ok_or(ApplyError::NoOpenEpisode)?;
                if ep.kc != *kc {
                    return Err(ApplyError::WrongKc { open: ep.kc, got: *kc });
                }
                if ep.awaiting != Awaiting::Answer {
                    return Err(ApplyError::NotAwaiting { expected: "an answer" });
                }
                ep.attempts.push(attempt.clone());
                state.attempts += 1;
                let verdict = attempt.evidence.verdict(&self.cfg.rating);
                if ep.placement || ep.told || verdict == Verdict::Pass {
                    return Ok(self.close(state, ev.ts));
                }
                let limit = if ep.intro { self.cfg.max_narrow_intro } else { self.cfg.max_narrow };
                ep.awaiting = if ep.depth < limit { Awaiting::Narrower } else { Awaiting::Tell };
                Ok(None)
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
                Ok(abandoned)
            }
            EventKind::DiagSkipped => {
                let abandoned = self.close(state, ev.ts);
                state.mode = Mode::Tutoring;
                state.diag = None;
                Ok(abandoned)
            }
            EventKind::ParamsSet { params } => {
                state.model = MemoryModel::new(params).map_err(ApplyError::BadParams)?;
                Ok(None)
            }
        }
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
                self.update_level(st, &ep, &out);
            }
            state.kcs[kc].last_explicit = Some(ts);
            if let Some(d) = state.diag.as_mut() {
                d.observe(&self.graph, &self.cfg.diag, kc, recalled);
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
            self.update_level(st, &ep, &out);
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
                let recently_told = st.told_at.is_some_and(|t| ep.started - t < self.cfg.unprompted_gap_ms);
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

    /// Whether `kc`'s prerequisites are in place for it to be introduced.
    pub fn ready(&self, state: &State, kc: Kc) -> bool {
        self.graph.parents(kc).iter().all(|&(p, _)| {
            let st = &state.kcs[p];
            st.mem.is_some() && (st.level >= 3 || st.inferred)
        })
    }
}
