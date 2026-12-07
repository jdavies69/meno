use super::learner::{Ctx, Learner};
use crate::evidence::Verdict;
use crate::graph::KcGraph;
use crate::memory::{DAY_MS, Ts};
use crate::rng::Rng;
use crate::schedule::Action;
use crate::state::{Engine, Event, EventKind, Mode, ReviewRecord, State};

#[derive(Clone, Debug)]
pub struct StudyCfg {
    pub days: u32,
    /// Questions answered plus sources read, per day.
    pub units_per_day: u32,
    pub probe_ms: Ts,
    pub tell_ms: Ts,
    /// Mastery is measured this long after the last study day.
    pub retention_days: f64,
    /// P(the grader calls a pass a fail, or a fail a pass).
    pub grader_noise: f64,
}

impl Default for StudyCfg {
    fn default() -> Self {
        Self { days: 14, units_per_day: 30, probe_ms: 60_000, tell_ms: 45_000, retention_days: 14.0, grader_noise: 0.0 }
    }
}

#[derive(Clone, Debug)]
pub struct RunResult {
    pub units: u32,
    /// Mean probability of passing a transfer question, `retention_days` after study ends.
    pub retained: f64,
    pub placement_questions: u32,
    pub records: Vec<ReviewRecord>,
    pub events: Vec<Event>,
    pub state: Option<State>,
}

impl RunResult {
    pub fn retained_per_100_units(&self) -> f64 {
        100.0 * self.retained / f64::from(self.units.max(1))
    }
}

/// Study with `engine`. The learner answers according to `truth`, which may be
/// a richer graph than the one the engine was given.
pub fn run_engine(
    engine: &Engine,
    truth: &KcGraph,
    learner: &mut Learner,
    study: &StudyCfg,
    start: Ts,
    mut noise: Rng,
) -> RunResult {
    let mut state = engine.initial_state(&[]).expect("default parameters are valid");
    let mut events: Vec<Event> = Vec::new();
    let mut records = Vec::new();
    let (mut units, mut placement_questions) = (0u32, 0u32);

    for day in 0..study.days {
        let mut now = start + (f64::from(day) * DAY_MS) as Ts;
        let (mut used, mut waited) = (0u32, 0 as Ts);
        while used < study.units_per_day {
            let kind = match engine.next_action(&state, now) {
                Action::Probe { kc, probe, depth, .. } => {
                    let ep = state.episode.as_ref().filter(|e| e.kc == kc && depth > 0);
                    let ctx = match ep {
                        None => Ctx::First,
                        Some(e) if e.told => Ctx::Retest,
                        Some(e) => match e.attempts.last().map(|a| a.evidence.verdict(&engine.cfg.rating)) {
                            Some(Verdict::Vague) => Ctx::AfterVague,
                            _ => Ctx::AfterWrong,
                        },
                    };
                    if state.mode == Mode::Placement {
                        placement_questions += 1;
                    }
                    let issued = Event { ts: now, kind: EventKind::ProbeIssued { kc, probe, depth } };
                    if let Some(r) = engine.apply(&mut state, &issued).expect("scheduler issues valid probes") {
                        records.push(r);
                    }
                    events.push(issued);
                    let mut attempt = learner.answer(truth, kc, ctx, now);
                    if noise.chance(study.grader_noise) {
                        flip(&mut attempt.evidence);
                    }
                    now += study.probe_ms;
                    EventKind::AttemptGraded { kc, attempt }
                }
                Action::Tell { kc } => {
                    learner.tell(truth, kc, now);
                    now += study.tell_ms;
                    EventKind::Told { kc }
                }
                // A short wait inside a session is fine; a long one ends the day.
                Action::Idle { until: Some(t) } if t - now <= 180_000 && waited + (t - now) <= 900_000 => {
                    waited += t - now;
                    now = t;
                    continue;
                }
                Action::Idle { .. } => break,
            };
            let ev = Event { ts: now, kind };
            if let Some(r) = engine.apply(&mut state, &ev).expect("harness produces valid events") {
                records.push(r);
            }
            events.push(ev);
            used += 1;
        }
        units += used;
    }

    let end = start + (f64::from(study.days) * DAY_MS) as Ts;
    let retained = learner.mastery(truth, end + (study.retention_days * DAY_MS) as Ts);
    RunResult { units, retained, placement_questions, records, events, state: Some(state) }
}

fn flip(e: &mut crate::evidence::Evidence) {
    use crate::evidence::Correctness::*;
    if e.correctness == Correct && e.misconception.is_none() {
        *e = crate::evidence::Evidence { correctness: Incorrect, completeness: 0.0, needs_narrower_probe: false, ..e.clone() };
    } else {
        *e = crate::evidence::Evidence {
            correctness: Correct,
            completeness: 1.0,
            misconception: None,
            needs_narrower_probe: false,
            ..e.clone()
        };
    }
}

/// Blocked practice: drill each KC to three passes in a row, in order, then
/// move on. No spacing within a block; a second pass through the course if
/// time remains.
pub fn run_blocked(truth: &KcGraph, learner: &mut Learner, study: &StudyCfg, start: Ts) -> RunResult {
    let order = truth.topo().to_vec();
    let (mut idx, mut streak, mut units) = (0usize, 0u32, 0u32);
    let cfg = crate::evidence::RatingCfg::default();
    for day in 0..study.days {
        let mut now = start + (f64::from(day) * DAY_MS) as Ts;
        let mut used = 0;
        while used < study.units_per_day {
            let k = order[idx];
            let a = learner.answer(truth, k, Ctx::First, now);
            now += study.probe_ms;
            used += 1;
            if a.evidence.verdict(&cfg) == Verdict::Pass {
                streak += 1;
            } else {
                streak = 0;
                if used < study.units_per_day {
                    learner.tell(truth, k, now);
                    now += study.tell_ms;
                    used += 1;
                }
            }
            if streak >= 3 {
                idx = (idx + 1) % order.len();
                streak = 0;
            }
        }
        units += used;
    }
    let end = start + (f64::from(study.days) * DAY_MS) as Ts;
    let retained = learner.mastery(truth, end + (study.retention_days * DAY_MS) as Ts);
    RunResult { units, retained, placement_questions: 0, records: Vec::new(), events: Vec::new(), state: None }
}
