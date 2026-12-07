//! Exploratory: print policy comparison numbers.
use elenchus_core::diagnostic::DiagCfg;
use elenchus_core::rng::Rng;
use elenchus_core::sim::*;
use elenchus_core::{Engine, EngineCfg, KcGraph};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let learners: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(100);
    let n: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(40);
    let units: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(30);
    let transfer: f64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let study = StudyCfg { units_per_day: units, ..StudyCfg::default() };
    let names = ["engine", "no-fire", "no-remed", "no-diag", "narrow0", "narrow1", "ask-first", "trust-1", "static", "blocked"];
    let mut sums = vec![(0.0f64, 0u64, 0u64); names.len()];
    let mut wins = vec![0u32; names.len()];
    let mut trust = 0.0;
    for seed in 0..learners {
        let mut rng = Rng::new(1000 + seed);
        let edges = layered(n, 6, &mut rng);
        let truth = KcGraph::new(n, &edges).unwrap();
        let flat = KcGraph::new(n, &[]).unwrap();
        let prior = rng.range(0.3, 0.9);
        let lcfg = LearnerCfg { prior_known: prior, transfer, ..LearnerCfg::default() };
        let base = Learner::new(&truth, lcfg, 0, rng.fork());
        let cfgs = [
            EngineCfg::default(),
            EngineCfg { fire: false, ..EngineCfg::default() },
            EngineCfg { remediation: false, ..EngineCfg::default() },
            EngineCfg { diag: DiagCfg { enabled: false, ..DiagCfg::default() }, ..EngineCfg::default() },
            EngineCfg { max_narrow: 0, ..EngineCfg::default() },
            EngineCfg { max_narrow: 1, ..EngineCfg::default() },
            EngineCfg { tell_first_when_unknown: false, ..EngineCfg::default() },
            EngineCfg { fire_prior: 0.99, ..EngineCfg::default() },
        ];
        let mut res = Vec::new();
        for c in cfgs {
            let mut l = base.clone();
            res.push(run_engine(&Engine::new(truth.clone(), c), &truth, &mut l, &study, 0, Rng::new(seed)));
        }
        let scfg = EngineCfg { diag: DiagCfg { enabled: false, ..DiagCfg::default() }, max_narrow: 0, ..EngineCfg::default() };
        let mut l = base.clone();
        res.push(run_engine(&Engine::new(flat.clone(), scfg), &truth, &mut l, &study, 0, Rng::new(seed)));
        let mut l = base.clone();
        res.push(run_blocked(&truth, &mut l, &study, 0));
        trust += res[0].state.as_ref().unwrap().fire_trust();
        for (i, r) in res.iter().enumerate() {
            sums[i].0 += r.retained;
            sums[i].1 += u64::from(r.units);
            sums[i].2 += u64::from(r.placement_questions);
            if i > 0 && res[0].retained > r.retained { wins[i] += 1; }
        }
    }
    println!("{learners} learners, {n} KCs, {units} units/day x 14 days, transfer {transfer}");
    println!("mean final trust in implicit credit: {:.2}", trust / learners as f64);
    println!("{:<10} {:>9} {:>8} {:>10} {:>8} {:>12}", "policy", "retained", "units", "per100u", "diagQ", "engine wins");
    for (i, name) in names.iter().enumerate() {
        let (r, u, q) = sums[i];
        let l = learners as f64;
        println!("{:<10} {:>9.3} {:>8.0} {:>10.4} {:>8.1} {:>11.0}%", name, r / l, u as f64 / l, 100.0 * r / u as f64, q as f64 / l, 100.0 * f64::from(wins[i]) / l);
    }
}
