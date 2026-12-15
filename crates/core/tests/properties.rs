//! Rules the state machine must never break, checked on directed cases and on
//! thousands of simulated event streams.

use meno_core::diagnostic::DiagCfg;
use meno_core::rng::Rng;
use meno_core::sim::{Learner, LearnerCfg, StudyCfg, layered, run_engine};
use meno_core::state::Mode;
use meno_core::{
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
        let attempt = Attempt { evidence: e, latency_ms: 50_000, answer_chars: 100, confidence: None, options: 0 };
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
fn replay_accepts_a_reissued_unanswered_follow_up() {
    let mut d = Driver::new(graph(1, &[]), no_placement());
    d.send(EventKind::Told { kc: 0 });
    d.probe(0, ProbeKind::ExplainWhy, 1);
    d.answer(0, evidence(Correctness::Correct));

    let expected = d.engine.replay(&[], &d.log).unwrap();
    assert_eq!(expected.1.len(), 1);
    let mut reissued = d.log[1].clone();
    reissued.ts += MIN / 2;
    d.log.insert(2, reissued);
    assert_eq!(d.engine.replay(&[], &d.log).unwrap(), expected);

    d.log[2].kind = EventKind::ProbeIssued { kc: 0, probe: ProbeKind::ExplainWhy, depth: 2 };
    assert!(d.engine.replay(&[], &d.log).is_err());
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
    let attempt = Attempt { evidence: evidence(Correctness::Correct), latency_ms: 1, answer_chars: 1, confidence: None, options: 0 };
    let graded = |kc| Event { ts: 0, kind: EventKind::AttemptGraded { kc, attempt: attempt.clone() } };
    assert!(engine.apply(&mut state, &graded(0)).is_err(), "an answer with no question");
    engine.apply(&mut state, &Event { ts: 0, kind: EventKind::ProbeIssued { kc: 0, probe: ProbeKind::Predict, depth: 0 } }).unwrap();
    assert!(engine.apply(&mut state, &graded(1)).is_err(), "an answer to a different KC");
    assert!(engine.apply(&mut state, &graded(7)).is_err(), "a KC outside the course");
    assert!(engine.apply(&mut state, &Event { ts: 0, kind: EventKind::ProbeIssued { kc: 0, probe: ProbeKind::Predict, depth: 1 } }).is_err());
}

#[test]
fn a_second_marking_that_passes_closes_the_episode_as_if_that_answer_had_passed() {
    let pass = Attempt { evidence: evidence(Correctness::Correct), latency_ms: 50_000, answer_chars: 100, confidence: None, options: 0 };
    let regraded = |kc, index| EventKind::Regraded { kc, index, attempt: pass.clone() };

    // What should have happened: the review is passed on its first answer.
    let mut fair = Driver::new(graph(2, &[(0, 1, 0.8)]), no_placement());
    fair.pass(0, ProbeKind::Predict);
    fair.now += 3 * DAY;
    fair.pass(0, ProbeKind::Predict);
    let (_, wanted) = fair.engine.replay(&[], &fair.log).unwrap();

    // What did happen: marked partial, so a narrower question was asked and passed.
    let mut d = Driver::new(graph(2, &[(0, 1, 0.8)]), no_placement());
    d.pass(0, ProbeKind::Predict);
    d.now += 3 * DAY;
    d.vague_then_pass(0);
    assert_eq!(d.engine.replay(&[], &d.log).unwrap().1.last().unwrap().rating, Rating::Hard);
    let harsh = d.state.kcs.clone();

    // Only a pass is a second marking worth recording, and only of an answer that was given.
    let try_event = |d: &mut Driver, kind| d.engine.apply(&mut d.state, &Event { ts: d.now, kind });
    let vague = Attempt { evidence: evidence(Correctness::Partial), ..pass.clone() };
    assert!(try_event(&mut d, EventKind::Regraded { kc: 0, index: 0, attempt: vague }).is_err());
    assert!(try_event(&mut d, regraded(0, 2)).is_err(), "the episode had two answers");
    assert!(try_event(&mut d, regraded(1, 0)).is_err(), "a different component");
    assert_eq!(d.state.kcs, harsh, "a refused event changes nothing");

    d.send(regraded(0, 0));
    assert_eq!(d.state.kcs, fair.state.kcs, "the learner stands where a fair first marking would have left them");
    assert!(try_event(&mut d, regraded(0, 0)).is_err(), "an answer is looked at again once");

    // The log keeps both markings; replaying it gives one record for the episode, the second.
    let (replayed, records) = d.engine.replay(&[], &d.log).unwrap();
    assert_eq!((replayed == d.state, &records), (true, &wanted));
    assert_eq!(d.log.iter().filter(|e| matches!(e.kind, EventKind::AttemptGraded { .. })).count(), 3);

    // Once another episode has opened, the last one is settled.
    let mut late = Driver::new(graph(2, &[(0, 1, 0.8)]), no_placement());
    late.pass(0, ProbeKind::Predict);
    late.now += 3 * DAY;
    late.vague_then_pass(0);
    late.probe(1, ProbeKind::Predict, 0);
    assert!(try_event(&mut late, regraded(0, 0)).is_err());

    // A source shown after the disputed answer has still been seen.
    let mut told = Driver::new(graph(1, &[]), no_placement());
    told.pass(0, ProbeKind::Predict);
    told.now += 3 * DAY;
    told.fail_then_told(0);
    let shown = told.state.kcs[0].told_at;
    told.send(regraded(0, 0));
    let st = &told.state.kcs[0];
    assert_eq!((st.told_at, st.lapses, st.checks), (shown, 0, 2));
    assert_eq!(told.engine.replay(&[], &told.log).unwrap().1.len(), 2);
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

#[test]
fn a_course_that_grows_keeps_its_history_and_replays_as_it_was_at_each_point() {
    // Three components, studied; then two more, one hanging off an old one.
    let small = graph(3, &[(0, 1, 0.8)]);
    let big = graph(5, &[(0, 1, 0.8), (1, 3, 0.8), (3, 4, 0.5)]);
    let mut d = Driver::new(small, no_placement());
    d.pass(0, ProbeKind::Predict);
    d.fail_then_told(1);
    // A question is waiting when the course grows.
    d.probe(2, ProbeKind::Predict, 0);
    let before = d.state.clone();

    d.engine = Engine::new(big.clone(), no_placement());
    d.send(EventKind::Grew { kcs: 3 });
    assert_eq!(d.state.kcs[..3], before.kcs[..], "what was studied is as it was");
    assert_eq!(d.state.kcs[3..], [Default::default(), Default::default()]);
    assert_eq!(d.state.episode, before.episode, "the waiting question is still waiting");
    d.answer(2, evidence(Correctness::Correct));
    d.pass(3, ProbeKind::Predict);
    check_invariants(&d.state);

    // The whole log, folded by the course as it now is, comes to the same state.
    let (replayed, _) = Engine::new(big.clone(), no_placement()).replay(&[], &d.log).unwrap();
    assert_eq!(replayed, d.state);
    // A size the course never had is refused, not absorbed.
    let mut wrong = d.log.clone();
    wrong.push(Event { ts: d.now, kind: EventKind::Grew { kcs: 2 } });
    assert!(Engine::new(big.clone(), no_placement()).replay(&[], &wrong).is_err());

    // Placement measures the course as it was, so it ends when the course grows.
    let cfg = EngineCfg::default();
    assert!(cfg.diag.enabled);
    let mut p = Driver::new(graph(3, &[(0, 1, 0.8)]), cfg.clone());
    let Action::Probe { kc, probe, .. } = p.engine.next_action(&p.state, p.now) else { panic!("expected a placement question") };
    p.probe(kc, probe, 0);
    p.answer(kc, evidence(Correctness::Correct));
    assert_eq!(p.state.mode, Mode::Placement);
    p.engine = Engine::new(big.clone(), cfg.clone());
    p.send(EventKind::Grew { kcs: 3 });
    assert_eq!((p.state.mode, p.state.kcs.len()), (Mode::Tutoring, 5));
    assert!(p.state.kcs[..3].iter().all(|k| k.belief.is_some()) && p.state.kcs[3..].iter().all(|k| k.belief.is_none()));
    p.pass(4, ProbeKind::Predict);
    let (replayed, _) = Engine::new(big, cfg).replay(&[], &p.log).unwrap();
    assert_eq!(replayed, p.state);
}

#[test]
fn a_component_set_aside_is_not_asked_about_and_comes_back_as_it_was() {
    // 0 -> 1 -> 2, and 3 by itself.
    let g = graph(4, &[(0, 1, 0.8), (1, 2, 0.8)]);
    let mut d = Driver::new(g.clone(), no_placement());
    d.pass(0, ProbeKind::Predict);
    d.fail_then_told(1);
    let before = d.state.kcs[1].clone();
    assert!(!d.engine.ready(&d.state, 2), "KC 2 waits for KC 1");

    // A question is waiting on KC 3 when it and KC 1 leave the plan.
    d.probe(3, ProbeKind::Predict, 0);
    d.send(EventKind::Planned { aside: vec![1, 3] });
    assert_eq!(d.state.episode, None, "the waiting question was dropped");
    assert_eq!(d.state.kcs[3].episodes, 0, "and was never answered, so it does not count");
    assert!(d.state.kcs[1].aside && d.state.kcs[3].aside && !d.state.kcs[0].aside);
    // What was learned about KC 1 is kept.
    assert_eq!(KcStateSansPlan::of(&d.state.kcs[1]), KcStateSansPlan::of(&before));
    // KC 2 no longer waits for a prerequisite nobody will teach.
    assert!(d.engine.ready(&d.state, 2));
    assert_eq!(d.engine.practise(&d.state, 1), Err("it is set aside; bring it back first"));

    // Nothing is asked about either, however long the study goes on.
    for _ in 0..40 {
        match d.engine.next_action(&d.state, d.now) {
            Action::Probe { kc, probe, depth: 0, .. } => {
                assert!(kc == 0 || kc == 2, "KC {kc} is set aside");
                d.pass(kc, probe);
            }
            Action::Probe { kc, probe, depth, .. } => {
                d.probe(kc, probe, depth);
                d.answer(kc, evidence(Correctness::Correct));
            }
            Action::Tell { kc } => d.send(EventKind::Told { kc }),
            // A little past the moment it falls due.
            Action::Idle { until } => d.now = until.map_or(d.now + DAY, |t| t.max(d.now) + MIN),
        }
        check_invariants(&d.state);
    }
    assert!(d.engine.mastered(&d.state), "the plan is two components, and both are mastered");
    assert!(d.state.kcs[3].mem.is_none());

    // Back in the plan, they are taken up where they were left.
    d.send(EventKind::Planned { aside: vec![] });
    assert!(d.state.kcs.iter().all(|k| !k.aside) && !d.engine.mastered(&d.state));
    assert!(matches!(d.engine.next_action(&d.state, d.now), Action::Probe { kc: 1 | 3, .. }));

    let (replayed, _) = Engine::new(g.clone(), no_placement()).replay(&[], &d.log).unwrap();
    assert_eq!(replayed, d.state);

    // A plan that names a component the course does not have, or leaves none, is refused.
    let engine = Engine::new(g, no_placement());
    let plan = |aside: Vec<Kc>| engine.apply(&mut d.state.clone(), &Event { ts: d.now, kind: EventKind::Planned { aside } });
    assert!(plan(vec![4]).is_err() && plan(vec![0, 1, 2, 3]).is_err());
    assert!(plan(vec![0, 1, 2]).is_ok());
}

/// A component's state apart from whether it is in the plan.
#[derive(Debug, PartialEq)]
struct KcStateSansPlan(meno_core::state::KcState);

impl KcStateSansPlan {
    fn of(st: &meno_core::state::KcState) -> Self {
        Self(meno_core::state::KcState { aside: false, ..st.clone() })
    }
}

#[test]
fn a_prerequisite_set_aside_is_not_walked_back_to() {
    let mut d = Driver::new(graph(4, &[(0, 1, 0.8), (1, 3, 0.8), (2, 3, 0.8)]), EngineCfg { fire: false, ..no_placement() });
    for k in 0..4 {
        d.pass(k, ProbeKind::Predict);
    }
    d.now += 40 * DAY;
    d.pass(2, ProbeKind::Predict);
    d.send(EventKind::Planned { aside: vec![1] });
    d.fail_then_told(3);
    assert!(d.state.remediation.is_empty(), "the stale prerequisite is out of the plan, and the other is fresh");

    // A walk already under way loses the suspects that leave the plan.
    d.send(EventKind::Planned { aside: vec![] });
    d.now += DAY;
    d.fail_then_told(3);
    assert_eq!(d.state.remediation.last().map(|r| r.suspects.clone()), Some(vec![1]));
    d.send(EventKind::Planned { aside: vec![1] });
    assert!(d.state.remediation.is_empty());
}

#[test]
fn placement_asks_only_about_the_plan_and_does_not_wait_on_the_rest() {
    let cfg = EngineCfg::default();
    let g = graph(8, &[(0, 1, 0.8), (1, 2, 0.8), (3, 4, 0.8), (4, 5, 0.8), (5, 6, 0.8), (6, 7, 0.8)]);
    let mut d = Driver::new(g.clone(), cfg.clone());
    d.send(EventKind::Planned { aside: vec![3, 4, 5, 6, 7] });
    let mut asked = 0;
    while let Action::Probe { kc, probe, purpose: Purpose::Placement, .. } = d.engine.next_action(&d.state, d.now) {
        assert!(kc < 3, "placement asked about KC {kc}, which is set aside");
        d.probe(kc, probe, 0);
        d.answer(kc, evidence(Correctness::Correct));
        asked += 1;
    }
    assert_eq!(d.state.mode, Mode::Tutoring);
    assert!(asked < cfg.diag.max_questions, "three components took {asked} questions");
    // The chain that was set aside was never settled, and placement ended all the same.
    assert!(d.state.kcs[3..].iter().any(|k| k.belief.is_some_and(|b| b > cfg.diag.lo && b < cfg.diag.hi)));

    // Setting aside everything placement was still unsure of ends it there.
    let mut d = Driver::new(g.clone(), cfg.clone());
    let Action::Probe { kc, probe, .. } = d.engine.next_action(&d.state, d.now) else { panic!("expected a placement question") };
    d.probe(kc, probe, 0);
    let open: Vec<Kc> = (0..8).filter(|&k| k != 0).collect();
    d.send(EventKind::Planned { aside: open });
    if d.state.mode == Mode::Placement {
        let Action::Probe { kc, probe, purpose: Purpose::Placement, .. } = d.engine.next_action(&d.state, d.now) else { panic!("placement is open and asks nothing") };
        assert_eq!(kc, 0);
        d.probe(kc, probe, 0);
        d.answer(kc, evidence(Correctness::Correct));
    }
    assert_eq!(d.state.mode, Mode::Tutoring);
    let (replayed, _) = Engine::new(g, cfg).replay(&[], &d.log).unwrap();
    assert_eq!(replayed, d.state);
}

#[test]
fn exam_learners_on_four_option_questions() {
    // Use the real reducer. Each trial represents an independent new concept.
    let mut rng = Rng::new(8327);
    let mut totals = [0; 3];
    for (profile, total) in totals.iter_mut().enumerate() {
        for _ in 0..500 {
            let mut d = Driver::new(graph(1, &[]), no_placement());
            d.send(EventKind::StudyGoal { exam: true });
            for round in 0..8 {
                let probability = match profile {
                    0 => 0.95,
                    1 => 0.25,
                    _ => if round < 3 { 0.25 } else { 0.90 },
                };
                let right = rng.chance(probability);
                d.probe(0, ProbeKind::Predict, 0);
                let pick = |right| EventKind::AttemptGraded { kc: 0, attempt: Attempt {
                    evidence: evidence(if right { Correctness::Correct } else { Correctness::Incorrect }),
                    latency_ms: 5000, answer_chars: 0, confidence: None, options: 4,
                }};
                d.send(pick(right));
                if !right && d.state.episode.is_some() {
                    d.probe(0, ProbeKind::Predict, 1);
                    d.send(pick(true));
                    assert_eq!(d.state.kcs[0].exam_streak, 0);
                }
                if d.level(0) >= 4 {
                    assert!(round >= 3);
                    *total += 1;
                    break;
                }
            }
        }
    }
    println!("Mastered within eight independent checks out of 500: strong {}, guessing {}, improving {}", totals[0], totals[1], totals[2]);
    assert!(totals[0] > 440 && totals[1] < 25 && totals[2] > 280 && totals[2] < totals[0]);
}

#[test]
fn knowledge_carried_from_another_course_moves_placement_and_gifts_nothing() {
    // A chain of five: what is carried at the top also speaks for what is beneath it.
    let chain = || graph(5, &[(0, 1, 0.8), (1, 2, 0.8), (2, 3, 0.8), (3, 4, 0.8)]);
    let belief = |d: &Driver, k: Kc| d.state.diag.as_ref().unwrap().marginal(k);
    let mut d = Driver::new(chain(), EngineCfg::default());
    let before: Vec<f32> = (0..5).map(|k| belief(&d, k)).collect();

    d.send(EventKind::Carried { kc: 3, level: 4, recall: 0.9 });
    assert!(belief(&d, 3) > before[3] + 0.1, "{} from {}", belief(&d, 3), before[3]);
    assert!(belief(&d, 0) > before[0] && belief(&d, 2) > before[2]);
    // It is not a question, and it is counted once.
    assert_eq!(d.state.diag.as_ref().unwrap().asked(), 0);
    let once = belief(&d, 3);
    d.send(EventKind::Carried { kc: 3, level: 5, recall: 0.9 });
    assert_eq!(belief(&d, 3), once);
    // Nothing is given: no memory, no level, and placement goes on asking.
    assert!(d.state.kcs.iter().all(|k| k.mem.is_none() && k.level == 0));
    assert_eq!(d.state.kcs.iter().map(|k| k.carried).collect::<Vec<_>>(), [false, false, false, true, false]);
    assert_eq!(d.state.mode, Mode::Placement);
    assert!(matches!(d.engine.next_action(&d.state, d.now), Action::Probe { purpose: Purpose::Placement, .. }));

    // Held below the level that counts as understood: no evidence.
    let mut weak = Driver::new(chain(), EngineCfg::default());
    weak.send(EventKind::Carried { kc: 3, level: 3, recall: 0.9 });
    assert_eq!((0..5).map(|k| belief(&weak, k)).collect::<Vec<_>>(), before);

    // Outside placement it is accepted and changes nothing.
    let mut late = Driver::new(chain(), no_placement());
    let was = late.state.clone();
    late.send(EventKind::Carried { kc: 3, level: 5, recall: 0.9 });
    assert!(late.state == was);
    assert!(late.engine.apply(&mut late.state, &Event { ts: 0, kind: EventKind::Carried { kc: 9, level: 5, recall: 0.9 } }).is_err());

    // The log replays to the same state, and an older log without the event still reads.
    let (replayed, _) = Engine::new(chain(), EngineCfg::default()).replay(&[], &d.log).unwrap();
    assert!(replayed == d.state);
    let json = serde_json::to_string(&d.log[0]).unwrap();
    assert!(json.contains(r#""kind":"carried""#), "{json}");

    // Whatever placement goes on to infer from it is provisional, never a
    // level that has to be earned.
    let mut all = Driver::new(graph(1, &[]), EngineCfg::default());
    all.send(EventKind::Carried { kc: 0, level: 5, recall: 0.9 });
    assert!(all.state.kcs[0].level <= 2);
}
