//! Rules the state machine must never break, checked on directed cases and on
//! thousands of simulated event streams.

use elenchus_core::diagnostic::DiagCfg;
use elenchus_core::rng::Rng;
use elenchus_core::sim::{Learner, LearnerCfg, StudyCfg, layered, run_engine};
use elenchus_core::state::Mode;
use elenchus_core::{
    Action, Attempt, Correctness, Edge, Engine, EngineCfg, Event, EventKind, Evidence, Kc, KcGraph, ProbeKind,
    Purpose, Rating, State, Ts,
};

const MIN: Ts = 60_000;
const DAY: Ts = 86_400_000;

fn no_placement() -> EngineCfg {
    EngineCfg { diag: DiagCfg { enabled: false, ..DiagCfg::default() }, ..EngineCfg::default() }
}

fn graph(n: usize, edges: &[(Kc, Kc, f32)]) -> KcGraph {
    let e: Vec<Edge> = edges.iter().map(|&(prereq, dependent, weight)| Edge { prereq, dependent, weight }).collect();
    KcGraph::new(n, &e).unwrap()
}

fn evidence(correctness: Correctness) -> Evidence {
    Evidence {
        correctness,
        reasoning_depth: 2,
        completeness: match correctness {
            Correctness::Correct => 1.0,
            Correctness::Partial => 0.4,
            Correctness::Incorrect => 0.0,
        },
        misconception: None,
        needs_narrower_probe: correctness == Correctness::Partial,
    }
}

/// Feeds hand-written episodes through the reducer.
struct Driver {
    engine: Engine,
    state: State,
    now: Ts,
    log: Vec<Event>,
}

impl Driver {
    fn new(g: KcGraph, cfg: EngineCfg) -> Self {
        let engine = Engine::new(g, cfg);
        let state = engine.initial_state(&[]).unwrap();
        Self { engine, state, now: 0, log: Vec::new() }
    }

    fn send(&mut self, kind: EventKind) {
        let ev = Event { ts: self.now, kind };
        self.engine.apply(&mut self.state, &ev).unwrap();
        self.log.push(ev);
        self.now += MIN;
    }

    fn probe(&mut self, kc: Kc, probe: ProbeKind, depth: u8) {
        self.send(EventKind::ProbeIssued { kc, probe, depth });
    }

    fn answer(&mut self, kc: Kc, e: Evidence) {
        let attempt = Attempt { evidence: e, latency_ms: 50_000, answer_chars: 100, confidence: None };
        self.send(EventKind::AttemptGraded { kc, attempt });
    }

    /// One question, answered correctly and completely.
    fn pass(&mut self, kc: Kc, probe: ProbeKind) {
        self.probe(kc, probe, 0);
        self.answer(kc, evidence(Correctness::Correct));
    }

    /// Wrong, wrong again on each narrower probe, shown the source, then a passed retest.
    fn fail_then_told(&mut self, kc: Kc) {
        self.probe(kc, ProbeKind::Predict, 0);
        self.answer(kc, evidence(Correctness::Incorrect));
        let mut depth = 0;
        while matches!(self.engine.next_action(&self.state, self.now), Action::Probe { depth: d, .. } if d > 0) {
            depth += 1;
            self.probe(kc, ProbeKind::Predict, depth);
            self.answer(kc, evidence(Correctness::Incorrect));
        }
        assert_eq!(self.engine.next_action(&self.state, self.now), Action::Tell { kc });
        self.send(EventKind::Told { kc });
        self.probe(kc, ProbeKind::ExplainWhy, depth + 1);
        self.answer(kc, evidence(Correctness::Correct));
    }

    /// Vague first, then a pass on the narrower probe.
    fn vague_then_pass(&mut self, kc: Kc) {
        self.probe(kc, ProbeKind::Predict, 0);
        self.answer(kc, evidence(Correctness::Partial));
        self.probe(kc, ProbeKind::Predict, 1);
        self.answer(kc, evidence(Correctness::Correct));
    }

    fn level(&self, kc: Kc) -> u8 {
        self.state.kcs[kc].level
    }
}

fn check_invariants(state: &State) {
    for (k, st) in state.kcs.iter().enumerate() {
        if st.level >= 4 {
            assert!(st.checks >= 2 && st.unprompted >= 1, "KC {k} at level {} without the evidence: {st:?}", st.level);
        }
        if st.level == 5 {
            assert!(st.edge_pass && st.explain_pass, "KC {k} at level 5 without both gates");
        }
        assert!(st.level <= 5);
        if let Some(m) = &st.mem {
            assert!(m.s.is_finite() && m.s > 0.0 && m.d.is_finite() && m.sf.is_finite());
        }
        assert!(st.mem_credit.is_none() || st.mem.is_some(), "KC {k} has credit but was never learned");
    }
}

#[test]
fn being_told_never_earns_mastery() {
    let mut d = Driver::new(graph(1, &[]), no_placement());
    for _ in 0..12 {
        d.fail_then_told(0);
        d.now += DAY;
        assert!(d.level(0) <= 1, "level {} after only told-then-retest", d.level(0));
    }
}

#[test]
fn assisted_passes_cap_at_level_three() {
    let mut d = Driver::new(graph(1, &[]), no_placement());
    d.pass(0, ProbeKind::Predict);
    for _ in 0..10 {
        d.now += DAY;
        d.vague_then_pass(0);
        assert!(d.level(0) <= 3);
    }
}

#[test]
fn a_pass_straight_after_the_answer_was_shown_is_not_unprompted() {
    let mut d = Driver::new(graph(1, &[]), no_placement());
    d.fail_then_told(0);
    // Two passes within ten minutes of the reveal: checks, but not unprompted recall.
    d.pass(0, ProbeKind::Predict);
    d.pass(0, ProbeKind::ExplainWhy);
    assert_eq!(d.level(0), 3);
    assert_eq!(d.state.kcs[0].unprompted, 0);
    // The same answer a day later is.
    d.now += DAY;
    d.pass(0, ProbeKind::Predict);
    assert_eq!(d.level(0), 4);
}

#[test]
fn level_four_needs_two_checks_and_level_five_needs_both_gates() {
    let mut d = Driver::new(graph(1, &[]), no_placement());
    d.pass(0, ProbeKind::Predict);
    assert_eq!(d.level(0), 3);
    d.now += DAY;
    d.pass(0, ProbeKind::Predict);
    assert_eq!(d.level(0), 4);
    d.now += DAY;
    d.pass(0, ProbeKind::EdgeCase);
    assert_eq!(d.level(0), 4, "an edge case alone is not enough");
    d.now += DAY;
    d.probe(0, ProbeKind::ExplainWhy, 0);
    d.answer(0, Evidence { reasoning_depth: 3, ..evidence(Correctness::Correct) });
    assert_eq!(d.level(0), 5);
    // A lapse costs the level and the evidence behind it.
    d.now += 30 * DAY;
    d.fail_then_told(0);
    assert_eq!(d.level(0), 3);
    assert_eq!(d.state.kcs[0].checks, 0);
}

#[test]
fn passing_a_dependent_credits_learned_prerequisites_only() {
    // 0 -> 2 at 0.8, 1 -> 2 at 0.8; KC 1 is never learned.
    let mut d = Driver::new(graph(3, &[(0, 2, 0.8), (1, 2, 0.8)]), no_placement());
    d.pass(0, ProbeKind::Predict);
    d.now += 3 * DAY;
    let before = d.state.retrievability(0, d.now + 5 * DAY).unwrap();
    let explicit = d.state.kcs[0].mem;
    d.pass(2, ProbeKind::Predict);
    let st = &d.state.kcs[0];
    assert!(st.mem_credit.is_some(), "learned prerequisite got no credit");
    assert!(d.state.retrievability(0, d.now + 5 * DAY).unwrap() > before);
    assert_eq!(d.state.kcs[0].mem, explicit, "the explicit-only state must not move");
    assert!(d.state.kcs[1].mem.is_none() && d.state.kcs[1].mem_credit.is_none());
    check_invariants(&d.state);
}

#[test]
fn assisted_or_failed_answers_give_no_credit() {
    let mut d = Driver::new(graph(2, &[(0, 1, 0.9)]), no_placement());
    d.pass(0, ProbeKind::Predict);
    d.fail_then_told(1);
    assert!(d.state.kcs[0].mem_credit.is_none(), "learning a dependent credited a prerequisite");
    d.now += 3 * DAY;
    d.vague_then_pass(1);
    assert!(d.state.kcs[0].mem_credit.is_none(), "a Hard rating credited a prerequisite");
    d.now += DAY;
    d.fail_then_told(1);
    assert!(d.state.kcs[0].mem_credit.is_none(), "a failure credited a prerequisite");
}

#[test]
fn trust_in_credit_follows_the_outcomes() {
    let run = |recalled: bool| {
        let mut d = Driver::new(graph(2, &[(0, 1, 0.9)]), no_placement());
        d.pass(0, ProbeKind::Predict);
        d.pass(1, ProbeKind::Predict);
        // KC 1 is passed repeatedly; KC 0 is credited each time and never reviewed.
        for _ in 0..6 {
            d.now += 6 * DAY;
            d.pass(1, ProbeKind::Predict);
        }
        d.now += 6 * DAY;
        let start = d.state.fire_trust();
        if recalled { d.pass(0, ProbeKind::Predict) } else { d.fail_then_told(0) }
        (start, d.state.fire_trust())
    };
    let (start, after_pass) = run(true);
    let (_, after_fail) = run(false);
    assert!(after_pass > start, "recalling a credited KC should raise trust: {start} -> {after_pass}");
    assert!(after_fail < start, "forgetting a credited KC should lower trust: {start} -> {after_fail}");
}

#[test]
fn a_failure_walks_back_to_the_weakest_prerequisite() {
    // KC 3 depends on 1 and 2; KC 1 depends on 0.
    let mut d = Driver::new(graph(4, &[(0, 1, 0.8), (1, 3, 0.8), (2, 3, 0.8)]), EngineCfg { fire: false, ..no_placement() });
    for k in 0..4 {
        d.pass(k, ProbeKind::Predict);
    }
    // KC 2 is fresh; KCs 0 and 1 have gone stale.
    d.now += 40 * DAY;
    d.pass(2, ProbeKind::Predict);
    d.fail_then_told(3);
    assert_eq!(d.state.remediation.last().map(|r| r.suspects.clone()), Some(vec![1]));
    let next = d.engine.next_action(&d.state, d.now);
    assert!(matches!(next, Action::Probe { kc: 1, depth: 0, purpose: Purpose::Remediate, .. }), "{next:?}");
    // KC 1 fails too: the walk goes one step further back.
    d.fail_then_told(1);
    let next = d.engine.next_action(&d.state, d.now);
    assert!(matches!(next, Action::Probe { kc: 0, depth: 0, purpose: Purpose::Remediate, .. }), "{next:?}");
    // KC 0 holds: the gap was at KC 1, and the walk is over.
    d.pass(0, ProbeKind::Predict);
    assert!(d.state.remediation.is_empty());
}

#[test]
fn a_recent_prerequisite_is_not_blamed() {
    let mut d = Driver::new(graph(2, &[(0, 1, 0.8)]), no_placement());
    d.pass(0, ProbeKind::Predict);
    d.pass(1, ProbeKind::Predict);
    d.now += 10 * MIN;
    d.fail_then_told(1);
    assert!(d.state.remediation.is_empty());
}

#[test]
fn new_material_waits_for_its_prerequisites() {
    let d = Driver::new(graph(3, &[(0, 1, 0.5), (1, 2, 0.5)]), no_placement());
    assert!(matches!(d.engine.next_action(&d.state, 0), Action::Probe { kc: 0, purpose: Purpose::Introduce, .. }));
    let mut d = d;
    d.fail_then_told(0);
    // KC 0 is level 1: KC 1 must not be introduced yet.
    for t in [0, 2 * MIN, 30 * MIN, DAY] {
        if let Action::Probe { kc, .. } | Action::Tell { kc } = d.engine.next_action(&d.state, d.now + t) {
            assert_eq!(kc, 0);
        }
    }
    d.now += DAY;
    d.pass(0, ProbeKind::Predict);
    assert!(matches!(d.engine.next_action(&d.state, d.now), Action::Probe { kc: 1, purpose: Purpose::Introduce, .. }));
}

#[test]
fn the_same_kc_is_not_asked_twice_running_when_another_is_due() {
    let mut d = Driver::new(graph(2, &[]), no_placement());
    d.pass(0, ProbeKind::Predict);
    d.pass(1, ProbeKind::Predict);
    d.now += 60 * DAY;
    let Action::Probe { kc: first, .. } = d.engine.next_action(&d.state, d.now) else { panic!("nothing due") };
    d.fail_then_told(first);
    let Action::Probe { kc: second, .. } = d.engine.next_action(&d.state, d.now) else { panic!("nothing due") };
    assert_ne!(first, second);
}

#[test]
fn giving_up_skips_the_narrower_probes_and_counts_as_a_lapse() {
    let mut d = Driver::new(graph(1, &[]), no_placement());
    // Learn it first, so that the full narrowing sequence would otherwise apply.
    d.pass(0, ProbeKind::Predict);
    d.now += 3 * DAY;
    d.pass(0, ProbeKind::ExplainWhy);
    assert_eq!(d.level(0), 4);
    d.now += 10 * DAY;

    d.probe(0, ProbeKind::EdgeCase, 0);
    d.send(EventKind::GaveUp { kc: 0 });
    assert_eq!(d.engine.next_action(&d.state, d.now), Action::Tell { kc: 0 }, "no narrower probe is offered");
    d.send(EventKind::Told { kc: 0 });
    d.probe(0, ProbeKind::ExplainWhy, 1);
    d.answer(0, evidence(Correctness::Correct));

    let st = &d.state.kcs[0];
    assert_eq!((st.level, st.lapses, st.checks, st.unprompted), (3, 1, 0, 0), "a reveal is a lapse, whatever the retest says");
    let (_, records) = d.engine.replay(&[], &d.log).unwrap();
    let last = records.last().unwrap();
    assert_eq!((last.rating, last.told, last.recalled), (Rating::Again, true, false));
}

#[test]
fn giving_up_is_only_accepted_while_a_question_is_open() {
    let mut d = Driver::new(graph(2, &[]), no_placement());
    let give_up = |d: &mut Driver, kc| d.engine.apply(&mut d.state, &Event { ts: d.now, kind: EventKind::GaveUp { kc } });
    assert!(give_up(&mut d, 0).is_err(), "nothing is open");
    d.probe(0, ProbeKind::Predict, 0);
    assert!(give_up(&mut d, 1).is_err(), "a different component is open");
    assert!(give_up(&mut d, 0).is_ok());
    assert!(give_up(&mut d, 0).is_err(), "already waiting for the source");

    // Placement measures; there is nothing to reveal, so there is nothing to give up to.
    let mut p = Driver::new(graph(2, &[]), EngineCfg::default());
    assert_eq!(p.state.mode, Mode::Placement);
    p.probe(0, ProbeKind::Predict, 0);
    assert!(give_up(&mut p, 0).is_err());
}

#[test]
fn invalid_event_sequences_are_rejected_not_absorbed() {
    let engine = Engine::new(graph(2, &[]), no_placement());
    let mut state = engine.initial_state(&[]).unwrap();
    let attempt = Attempt { evidence: evidence(Correctness::Correct), latency_ms: 1, answer_chars: 1, confidence: None };
    let graded = |kc| Event { ts: 0, kind: EventKind::AttemptGraded { kc, attempt: attempt.clone() } };
    assert!(engine.apply(&mut state, &graded(0)).is_err(), "an answer with no question");
    engine.apply(&mut state, &Event { ts: 0, kind: EventKind::ProbeIssued { kc: 0, probe: ProbeKind::Predict, depth: 0 } }).unwrap();
    assert!(engine.apply(&mut state, &graded(1)).is_err(), "an answer to a different KC");
    assert!(engine.apply(&mut state, &graded(7)).is_err(), "a KC outside the course");
    assert!(engine.apply(&mut state, &Event { ts: 0, kind: EventKind::ProbeIssued { kc: 0, probe: ProbeKind::Predict, depth: 1 } }).is_err());
}

/// Simulated study, with a grader that is wrong 10% of the time.
fn simulated(seed: u64, cfg: EngineCfg) -> (Engine, Vec<Event>, State) {
    let mut rng = Rng::new(seed);
    let n = 12 + rng.below(30);
    let g = KcGraph::new(n, &layered(n, 5, &mut rng)).unwrap();
    let engine = Engine::new(g.clone(), cfg);
    let mut learner = Learner::new(&g, LearnerCfg { prior_known: rng.range(0.2, 0.9), ..LearnerCfg::default() }, 0, rng.fork());
    let study = StudyCfg { days: 10, units_per_day: 25, grader_noise: 0.1, ..StudyCfg::default() };
    let r = run_engine(&engine, &g, &mut learner, &study, 0, rng.fork());
    (engine, r.events, r.state.unwrap())
}

#[test]
fn invariants_hold_after_every_event_of_simulated_study() {
    for seed in 0..60 {
        let (engine, events, _) = simulated(seed, EngineCfg::default());
        let mut state = engine.initial_state(&[]).unwrap();
        for ev in &events {
            engine.apply(&mut state, ev).unwrap();
            check_invariants(&state);
        }
        assert_eq!(state.mode, Mode::Tutoring, "placement never finished");
    }
}

#[test]
fn replay_is_bit_identical_and_survives_serialisation() {
    for seed in 100..130 {
        let (engine, events, live) = simulated(seed, EngineCfg::default());
        let (replayed, records) = engine.replay(&[], &events).unwrap();
        assert!(replayed == live, "seed {seed}: replay diverged from the live state");

        let json = serde_json::to_string(&events).unwrap();
        let back: Vec<Event> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, events);
        let (again, records_again) = engine.replay(&[], &back).unwrap();
        assert!(again == live);
        assert_eq!(records, records_again);

        // The configuration round-trips too, so a stored course replays the same.
        let cfg: EngineCfg = serde_json::from_str(&serde_json::to_string(&engine.cfg).unwrap()).unwrap();
        assert_eq!(cfg, engine.cfg);
    }
}

#[test]
fn every_closed_episode_has_a_consistent_record() {
    let (engine, events, _) = simulated(7, EngineCfg::default());
    let (_, records) = engine.replay(&[], &events).unwrap();
    assert!(records.len() > 50);
    for r in &records {
        assert_eq!(r.recalled, r.rating != Rating::Again);
        if r.told {
            assert_eq!(r.rating, Rating::Again);
        }
        if let Some(p) = r.predicted_r {
            assert!((0.0..=1.0).contains(&p));
        }
        if r.purpose == Purpose::Introduce {
            assert!(r.predicted_r.is_none(), "a first exposure has nothing to predict from");
        }
    }
}
