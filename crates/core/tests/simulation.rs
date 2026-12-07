//! Monte Carlo checks of placement, policy and calibration against synthetic
//! learners whose true state is known. No LLM is involved.

use elenchus_core::diagnostic::{DiagCfg, Diagnostic};
use elenchus_core::fit;
use elenchus_core::metrics::{bootstrap_mean_ci, calibration};
use elenchus_core::rng::Rng;
use elenchus_core::sim::{Learner, LearnerCfg, RunResult, StudyCfg, layered, run_blocked, run_engine};
use elenchus_core::{Edge, Engine, EngineCfg, Kc, KcGraph, Purpose, ReviewRecord};

fn chain(n: usize) -> KcGraph {
    let edges: Vec<Edge> = (1..n).map(|k| Edge { prereq: k - 1, dependent: k, weight: 0.5 }).collect();
    KcGraph::new(n, &edges).unwrap()
}

/// A random prerequisite-respecting knowledge state.
fn random_truth(g: &KcGraph, p: f64, rng: &mut Rng) -> Vec<bool> {
    let mut known = vec![false; g.len()];
    for &k in g.topo() {
        known[k] = g.parents(k).iter().all(|&(q, _)| known[q]) && rng.chance(p);
    }
    known
}

fn noisy(truth: bool, cfg: &DiagCfg, rng: &mut Rng) -> bool {
    if truth { !rng.chance(f64::from(cfg.slip)) } else { rng.chance(f64::from(cfg.guess)) }
}

fn accuracy(d: &Diagnostic, truth: &[bool]) -> f64 {
    let right = truth.iter().enumerate().filter(|&(k, &t)| (d.marginal(k) >= 0.5) == t).count();
    right as f64 / truth.len() as f64
}

/// Returns (questions asked, classification accuracy) for adaptive placement,
/// and the accuracy of asking the same number of pre-chosen questions.
fn place(g: &KcGraph, truth: &[bool], cfg: &DiagCfg, rng: &mut Rng) -> (u32, f64, f64) {
    let mut adaptive = Diagnostic::new(g, cfg, rng.next_u64());
    while let Some(k) = adaptive.next_question(cfg) {
        adaptive.observe(g, cfg, k, noisy(truth[k], cfg, rng));
    }
    let asked = adaptive.asked();
    // A fixed quiz: the same number of questions, spread evenly from easy to hard.
    let mut fixed = Diagnostic::new(g, cfg, rng.next_u64());
    for i in 0..asked as usize {
        let k: Kc = g.topo()[(2 * i + 1) * g.len() / (2 * asked as usize)];
        fixed.observe(g, cfg, k, noisy(truth[k], cfg, rng));
    }
    (asked, accuracy(&adaptive, truth), accuracy(&fixed, truth))
}

#[test]
fn placement_on_a_chain_is_binary_search() {
    let g = chain(15);
    let cfg = DiagCfg::default();
    let mut rng = Rng::new(11);
    let (mut asked, mut acc, mut fixed) = (0.0, 0.0, 0.0);
    let trials = 300;
    for t in 0..trials {
        // Knowledge stops at a uniformly random point.
        let cutoff = t % 16;
        let truth: Vec<bool> = (0..15).map(|k| k < cutoff).collect();
        let (a, x, f) = place(&g, &truth, &cfg, &mut rng);
        asked += f64::from(a);
        acc += x;
        fixed += f;
    }
    let (asked, acc, fixed) = (asked / trials as f64, acc / trials as f64, fixed / trials as f64);
    println!("chain of 15: {asked:.2} questions, accuracy {acc:.3}; fixed quiz of the same length {fixed:.3}");
    // log2(16) = 4 questions would suffice without noise; a linear quiz needs 15.
    assert!(asked <= 6.5, "asked {asked}");
    assert!(acc >= 0.93, "accuracy {acc}");
    assert!(acc > fixed + 0.03, "adaptive {acc} vs fixed {fixed}");
}

#[test]
fn placement_on_random_courses_beats_a_fixed_quiz() {
    let cfg = DiagCfg::default();
    let mut rng = Rng::new(12);
    let (mut asked, mut acc, mut fixed, mut base) = (0.0, 0.0, 0.0, 0.0);
    let trials = 200;
    for _ in 0..trials {
        let n = 40;
        let g = KcGraph::new(n, &layered(n, 6, &mut rng)).unwrap();
        let p = rng.range(0.3, 0.95);
        let truth = random_truth(&g, p, &mut rng);
        let (a, x, f) = place(&g, &truth, &cfg, &mut rng);
        asked += f64::from(a);
        acc += x;
        fixed += f;
        // Guessing "unknown" or "known" for everything, whichever is better.
        let known = truth.iter().filter(|&&t| t).count() as f64 / n as f64;
        base += known.max(1.0 - known);
    }
    let t = trials as f64;
    println!(
        "40-KC courses: {:.1} questions, accuracy {:.3}; fixed quiz {:.3}; best constant guess {:.3}",
        asked / t, acc / t, fixed / t, base / t
    );
    assert!(asked / t <= f64::from(cfg.max_questions));
    assert!(acc / t >= 0.85, "accuracy {}", acc / t);
    assert!(acc / t > fixed / t + 0.02, "adaptive {} vs fixed {}", acc / t, fixed / t);
    assert!(acc / t > base / t + 0.05, "adaptive {} vs constant {}", acc / t, base / t);
}

const KCS: usize = 40;

struct Trial {
    engine: RunResult,
    no_fire: RunResult,
    flashcards: RunResult,
    blocked: RunResult,
}

/// One learner studied four ways. Each policy gets its own copy of the same
/// learner, the same course and the same daily budget.
fn trial(seed: u64, transfer: f64, units_per_day: u32) -> Trial {
    let mut rng = Rng::new(50_000 + seed);
    let truth = KcGraph::new(KCS, &layered(KCS, 6, &mut rng)).unwrap();
    let lcfg = LearnerCfg { prior_known: rng.range(0.3, 0.9), transfer, ..LearnerCfg::default() };
    let learner = Learner::new(&truth, lcfg, 0, rng.fork());
    let study = StudyCfg { units_per_day, ..StudyCfg::default() };
    let run = |graph: KcGraph, cfg: EngineCfg| {
        run_engine(&Engine::new(graph, cfg), &truth, &mut learner.clone(), &study, 0, Rng::new(seed))
    };
    // Flashcards: the same FSRS scheduler over the same material in source
    // order, but no graph, no placement, and the answer shown after one miss.
    let cards = EngineCfg { diag: DiagCfg { enabled: false, ..DiagCfg::default() }, max_narrow: 0, ..EngineCfg::default() };
    Trial {
        engine: run(truth.clone(), EngineCfg::default()),
        no_fire: run(truth.clone(), EngineCfg { fire: false, ..EngineCfg::default() }),
        flashcards: run(KcGraph::new(KCS, &[]).unwrap(), cards),
        blocked: run_blocked(&truth, &mut learner.clone(), &study, 0),
    }
}

fn paired(name: &str, diffs: &[f64]) -> (f64, f64, f64) {
    let ci = bootstrap_mean_ci(diffs, 2000, 0.95, &mut Rng::new(99));
    let wins = diffs.iter().filter(|&&d| d > 0.0).count() as f64 / diffs.len() as f64;
    println!("  {name}: mean {:+.4}, 95% CI [{:+.4}, {:+.4}], better for {:.0}% of learners", ci.0, ci.1, ci.2, 100.0 * wins);
    ci
}

fn mean(xs: impl Iterator<Item = f64>) -> f64 {
    let v: Vec<f64> = xs.collect();
    v.iter().sum::<f64>() / v.len() as f64
}

#[test]
fn engine_retains_more_per_review_than_flashcards_and_blocked_practice() {
    let trials: Vec<Trial> = (0..200).map(|s| trial(s, 1.0, 15)).collect();
    println!(
        "retained after 14 days, 15 units/day for 14 days: engine {:.3}, flashcards {:.3}, blocked {:.3}",
        mean(trials.iter().map(|t| t.engine.retained)),
        mean(trials.iter().map(|t| t.flashcards.retained)),
        mean(trials.iter().map(|t| t.blocked.retained)),
    );
    println!("retained per 100 units, engine minus baseline:");
    let per = |r: &RunResult| r.retained_per_100_units();
    let cards = paired("flashcards", &trials.iter().map(|t| per(&t.engine) - per(&t.flashcards)).collect::<Vec<_>>());
    let blocked = paired("blocked", &trials.iter().map(|t| per(&t.engine) - per(&t.blocked)).collect::<Vec<_>>());
    assert!(cards.1 > 0.0, "no reliable gain over flashcards: {cards:?}");
    assert!(blocked.1 > 0.0, "no reliable gain over blocked practice: {blocked:?}");
}

#[test]
fn implicit_credit_helps_when_real_and_costs_little_when_not() {
    println!("retained, engine minus the same engine without implicit credit:");
    let real: Vec<Trial> = (0..200).map(|s| trial(s, 1.0, 15)).collect();
    let gain = paired("credit is real", &real.iter().map(|t| t.engine.retained - t.no_fire.retained).collect::<Vec<_>>());
    assert!(gain.1 > 0.0, "implicit credit did not help when the learner really gets it: {gain:?}");

    // The edge weights come from a model. Here they are entirely wrong: the
    // learner gets no implicit practice at all.
    let absent: Vec<Trial> = (0..200).map(|s| trial(s, 0.0, 15)).collect();
    let loss = paired("credit is absent", &absent.iter().map(|t| t.engine.retained - t.no_fire.retained).collect::<Vec<_>>());
    let trust = |ts: &[Trial]| mean(ts.iter().map(|t| t.engine.state.as_ref().unwrap().fire_trust()));
    println!("  final trust in credit: {:.2} when real, {:.2} when absent", trust(&real), trust(&absent));
    assert!(loss.0 > -0.06, "wrong edge weights cost too much: {loss:?}");
    assert!(trust(&real) > trust(&absent) + 0.05, "outcomes did not move trust the right way");
    // Even with every weight wrong, the engine should not fall behind flashcards.
    let cards = paired("credit is absent, vs flashcards", &absent.iter().map(|t| t.engine.retained - t.flashcards.retained).collect::<Vec<_>>());
    assert!(cards.0 > -0.01, "{cards:?}");
}

fn predictions(records: &[ReviewRecord]) -> Vec<(f64, bool)> {
    records.iter().filter(|r| r.purpose != Purpose::Placement).filter_map(|r| r.predicted_r.map(|p| (p, r.recalled))).collect()
}

#[test]
fn predicted_recall_is_informative_and_fitting_improves_it() {
    // Calibration as the engine experienced it: its own prediction at the
    // moment each question was asked, against what happened.
    let trials: Vec<Trial> = (0..60).map(|s| trial(1000 + s, 1.0, 20)).collect();
    let pairs: Vec<(f64, bool)> = trials.iter().flat_map(|t| predictions(&t.engine.records)).collect();
    let c = calibration(&pairs, 10).unwrap();
    println!(
        "{} predictions: predicted {:.3}, observed {:.3}, log loss {:.4} (constant predictor {:.4}), RMSE(bins) {:.4}",
        c.n, c.mean_predicted, c.observed, c.log_loss, c.baseline_log_loss, c.rmse_bins
    );
    for b in &c.bins {
        println!("  {:.1}-{:.1}: n={:<5} predicted {:.3} observed {:.3}", b.lo, b.hi, b.n, b.mean_predicted, b.observed);
    }
    // FSRS-7 defaults were not fitted to this learner, whose forgetting curve
    // is a different shape. They should still rank reviews by risk.
    let hi: Vec<&(f64, bool)> = pairs.iter().filter(|p| p.0 >= 0.8).collect();
    let lo: Vec<&(f64, bool)> = pairs.iter().filter(|p| p.0 < 0.6).collect();
    let rate = |v: &[&(f64, bool)]| v.iter().filter(|p| p.1).count() as f64 / v.len() as f64;
    assert!(rate(&hi) > rate(&lo) + 0.1, "predictions do not separate safe from risky reviews");
    assert!(c.rmse_bins < 0.15, "RMSE(bins) {}", c.rmse_bins);

    // Fit on forty learners' explicit reviews, score on twenty others.
    let items = |ts: &[Trial]| {
        let mut all = Vec::new();
        let mut ids = Vec::new();
        for (i, t) in ts.iter().enumerate() {
            let (it, id) = fit::training_items(&t.no_fire.records);
            ids.extend(id.into_iter().map(|k| k + 1000 * i as i64));
            all.extend(it);
        }
        (all, ids)
    };
    let (train, train_ids) = items(&trials[..40]);
    let (test, _) = items(&trials[40..]);
    let before = fit::evaluate(&[], &test).unwrap();
    let started = std::time::Instant::now();
    let params = fit::optimise(train.clone(), train_ids).unwrap();
    let after = fit::evaluate(&params, &test).unwrap();
    println!(
        "fit on {} reviews in {:.1?}; held-out log loss {:.4} -> {:.4}, RMSE(bins) {:.4} -> {:.4}",
        train.len(), started.elapsed(), before.log_loss, after.log_loss, before.rmse_bins, after.rmse_bins
    );
    assert!(after.log_loss < before.log_loss, "fitting did not improve held-out log loss");
}
