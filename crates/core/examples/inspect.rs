//! Exploratory: where do the units go, and are predictions calibrated?
use elenchus_core::diagnostic::DiagCfg;
use elenchus_core::rng::Rng;
use elenchus_core::sim::*;
use elenchus_core::{Engine, EngineCfg, KcGraph, Purpose};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let learners: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(100);
    let units: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(30);
    let n = 40;
    let study = StudyCfg { units_per_day: units, ..StudyCfg::default() };
    for (name, which) in [("engine", 0), ("no-fire", 1), ("no-diag", 2), ("static", 3)] {
        let mut by = [0u32; 4];
        let (mut told, mut eps, mut known_end, mut known_start, mut ret, mut tot_units) = (0u32, 0u32, 0usize, 0usize, 0.0, 0u32);
        let (mut pred, mut act, mut cnt) = (0.0, 0.0, 0u32);
        let mut bins = vec![(0.0f64, 0.0f64, 0u32); 10];
        for seed in 0..learners {
            let mut rng = Rng::new(1000 + seed);
            let edges = layered(n, 6, &mut rng);
            let truth = KcGraph::new(n, &edges).unwrap();
            let prior = rng.range(0.3, 0.9);
            let mut l = Learner::new(&truth, LearnerCfg { prior_known: prior, ..LearnerCfg::default() }, 0, rng.fork());
            known_start += l.kcs.iter().filter(|k| k.known).count();
            let nodiag = DiagCfg { enabled: false, ..DiagCfg::default() };
            let (g, cfg) = match which {
                0 => (truth.clone(), EngineCfg::default()),
                1 => (truth.clone(), EngineCfg { fire: false, ..EngineCfg::default() }),
                2 => (truth.clone(), EngineCfg { diag: nodiag, ..EngineCfg::default() }),
                _ => (KcGraph::new(n, &[]).unwrap(), EngineCfg { diag: nodiag, max_narrow: 0, ..EngineCfg::default() }),
            };
            let r = run_engine(&Engine::new(g, cfg), &truth, &mut l, &study, 0, Rng::new(seed));
            known_end += l.kcs.iter().filter(|k| k.known).count();
            ret += r.retained;
            tot_units += r.units;
            for rec in &r.records {
                by[match rec.purpose { Purpose::Placement => 0, Purpose::Introduce => 1, Purpose::Review => 2, Purpose::Remediate => 3 }] += 1;
                eps += 1;
                told += u32::from(rec.told);
                if let (Some(p), true) = (rec.predicted_r, rec.purpose != Purpose::Placement) {
                    pred += p; act += f64::from(u8::from(rec.recalled)); cnt += 1;
                    let b = ((p * 10.0) as usize).min(9);
                    bins[b].0 += p; bins[b].1 += f64::from(u8::from(rec.recalled)); bins[b].2 += 1;
                }
            }
        }
        let l = learners as f64;
        println!("\n{name}: retained {:.3} units {:.0} | episodes: placement {:.1} intro {:.1} review {:.1} remediate {:.1} | told {:.1} | known {:.1} -> {:.1}",
            ret / l, f64::from(tot_units) / l, f64::from(by[0]) / l, f64::from(by[1]) / l, f64::from(by[2]) / l, f64::from(by[3]) / l, f64::from(told) / l, known_start as f64 / l, known_end as f64 / l);
        let _ = eps;
        println!("  reviews with a prediction: {} mean predicted {:.3} actual {:.3}", cnt, pred / f64::from(cnt), act / f64::from(cnt));
        let row: Vec<String> = bins.iter().filter(|b| b.2 > 30).map(|b| format!("{:.2}->{:.2} (n={})", b.0 / f64::from(b.2), b.1 / f64::from(b.2), b.2)).collect();
        println!("  bins: {}", row.join("  "));
    }
}
