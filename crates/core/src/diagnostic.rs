//! Placement: a posterior over which KCs the learner already has, and which
//! question to ask next.
//!
//! A knowledge state is a subset of KCs. The prior says a KC is known with
//! probability `pi_k` when all its prerequisites are known and `leak`
//! otherwise, with `pi_k = (D_k + 1) / (D_k + 2)` for a KC with `D_k`
//! descendants. On a chain this is the uniform prior over where the learner's
//! knowledge stops, so greedy question selection is binary search.

use crate::graph::{Kc, KcGraph};
use crate::rng::Rng;
use serde::{Deserialize, Serialize};

/// Knowledge states are stored as bitmasks.
pub const MAX_KCS: usize = 128;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiagCfg {
    pub enabled: bool,
    /// P(known | some prerequisite unknown).
    pub leak: f32,
    /// P(wrong | known).
    pub slip: f32,
    /// P(right | unknown).
    pub guess: f32,
    /// Placement stops once every marginal is outside (lo, hi).
    pub lo: f32,
    pub hi: f32,
    pub max_questions: u32,
    pub particles: usize,
    /// Gibbs sweeps per particle after a resample.
    pub sweeps: usize,
}

impl DiagCfg {
    /// P(right | unknown) for an answer picked from `options`, or written if
    /// that is 0. Picking blind from four is right a quarter of the time.
    pub fn guess_among(&self, options: u8) -> f64 {
        let written = f64::from(self.guess);
        if options == 0 { written } else { written.max(1.0 / f64::from(options)).min(0.5) }
    }
}

impl Default for DiagCfg {
    fn default() -> Self {
        Self { enabled: true, leak: 0.02, slip: 0.10, guess: 0.05, lo: 0.15, hi: 0.85, max_questions: 12, particles: 4000, sweeps: 4 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    particles: Vec<u128>,
    weights: Vec<f64>,
    /// Written answers, counted.
    right: Vec<u32>,
    wrong: Vec<u32>,
    /// Log odds of knowing each KC from the answers that were picked from
    /// options, whose weight depends on how many there were.
    picked: Vec<f64>,
    prior: Vec<f64>,
    marginal: Vec<f32>,
    /// Components that are out of the plan, as a bitmask: not asked about,
    /// and not waited on.
    aside: u128,
    /// Components the learner was found to hold elsewhere, as a bitmask.
    carried: u128,
    asked: u32,
    rng: Rng,
}

/// What a component held in another course counts for: as much as the right
/// answer picked from this many options. The match between the two is a
/// model's reading of two texts, not a measurement of the learner.
pub const CARRIED_AS_PICK_FROM: u8 = 3;

fn entropy(p: f64) -> f64 {
    if p <= 0.0 || p >= 1.0 { 0.0 } else { -(p * p.log2() + (1.0 - p) * (1.0 - p).log2()) }
}

/// `pi_k` for every KC.
pub fn structural_prior(graph: &KcGraph) -> Vec<f64> {
    let n = graph.len();
    let mut desc: Vec<u128> = vec![0; n];
    for &k in graph.topo().iter().rev() {
        for &(c, _) in graph.children(k) {
            desc[k] |= desc[c] | (1u128 << c);
        }
    }
    desc.iter().map(|d| (f64::from(d.count_ones()) + 1.0) / (f64::from(d.count_ones()) + 2.0)).collect()
}

/// Sequential Monte Carlo over knowledge states.
///
/// Particles are drawn exactly from the prior and reweighted by each answer,
/// which keeps the balance between distant modes right (for example "guessed
/// the hard one" against "knows everything beneath it"). When the weights
/// degenerate the particles are resampled and refreshed with Gibbs sweeps.
/// Gibbs alone was tried first and was measurably wrong: single-site moves
/// cross between those modes too slowly.
impl Diagnostic {
    pub fn new(graph: &KcGraph, cfg: &DiagCfg, seed: u64) -> Self {
        assert!(graph.len() <= MAX_KCS, "placement supports at most {MAX_KCS} KCs");
        let mut d = Self {
            particles: vec![0; cfg.particles],
            weights: vec![1.0; cfg.particles],
            right: vec![0; graph.len()],
            wrong: vec![0; graph.len()],
            picked: vec![0.0; graph.len()],
            prior: structural_prior(graph),
            marginal: vec![0.0; graph.len()],
            aside: 0,
            carried: 0,
            asked: 0,
            rng: Rng::new(seed),
        };
        for i in 0..d.particles.len() {
            let mut x = 0u128;
            for &k in graph.topo() {
                let all = graph.parents(k).iter().all(|&(p, _)| x >> p & 1 == 1);
                let p = if all { d.prior[k] } else { f64::from(cfg.leak) };
                if d.rng.chance(p) {
                    x |= 1 << k;
                }
            }
            d.particles[i] = x;
        }
        d.refresh_marginals();
        d
    }

    pub fn asked(&self) -> u32 {
        self.asked
    }

    /// Say which components are out of the plan, as a bitmask. They are still
    /// inferred about, through the graph, from the answers to the others.
    pub fn set_aside(&mut self, mask: u128) {
        self.aside = mask;
    }

    fn open(&self, cfg: &DiagCfg, k: Kc) -> bool {
        self.aside >> k & 1 == 0 && self.marginal[k] > cfg.lo && self.marginal[k] < cfg.hi
    }

    pub fn marginal(&self, k: Kc) -> f32 {
        self.marginal[k]
    }

    /// Take in one answer. `options` is how many it was picked from, or 0 if
    /// it was written.
    pub fn observe(&mut self, graph: &KcGraph, cfg: &DiagCfg, k: Kc, correct: bool, options: u8) {
        let (slip, guess) = (f64::from(cfg.slip), cfg.guess_among(options));
        match (options, correct) {
            (0, true) => self.right[k] += 1,
            (0, false) => self.wrong[k] += 1,
            (_, true) => self.picked[k] += ((1.0 - slip) / guess).ln(),
            (_, false) => self.picked[k] += (slip / (1.0 - guess)).ln(),
        }
        self.asked += 1;
        for (x, w) in self.particles.iter().zip(self.weights.iter_mut()) {
            *w *= match (x >> k & 1 == 1, correct) {
                (true, true) => 1.0 - slip,
                (true, false) => slip,
                (false, true) => guess,
                (false, false) => 1.0 - guess,
            };
        }
        let sum: f64 = self.weights.iter().sum();
        let sum_sq: f64 = self.weights.iter().map(|w| w * w).sum();
        if sum * sum / sum_sq < self.particles.len() as f64 / 2.0 {
            self.resample(sum);
            self.rejuvenate(graph, cfg);
        }
        self.refresh_marginals();
    }

    /// Take in that the learner holds a matching component in another course.
    /// It moves the belief and is not a question: it does not count toward
    /// the limit, and the component may still be asked about. Counted once.
    pub fn carry(&mut self, graph: &KcGraph, cfg: &DiagCfg, k: Kc) {
        if self.carried >> k & 1 == 1 {
            return;
        }
        self.carried |= 1 << k;
        self.observe(graph, cfg, k, true, CARRIED_AS_PICK_FROM);
        self.asked -= 1;
    }

    pub fn was_carried(&self, k: Kc) -> bool {
        self.carried >> k & 1 == 1
    }

    /// Systematic resampling to equal weights.
    fn resample(&mut self, sum: f64) {
        let m = self.particles.len();
        let step = sum / m as f64;
        let mut target = self.rng.f64() * step;
        let mut out = Vec::with_capacity(m);
        let mut acc = 0.0;
        for (x, w) in self.particles.iter().zip(&self.weights) {
            acc += w;
            while target < acc && out.len() < m {
                out.push(*x);
                target += step;
            }
        }
        while out.len() < m {
            out.push(*self.particles.last().unwrap());
        }
        self.particles = out;
        self.weights.fill(1.0);
    }

    fn log_odds(&self, graph: &KcGraph, cfg: &DiagCfg, x: u128, k: Kc) -> f64 {
        let (leak, slip, guess) = (f64::from(cfg.leak), f64::from(cfg.slip), f64::from(cfg.guess));
        let known = |j: Kc| x >> j & 1 == 1;
        let p_k = if graph.parents(k).iter().all(|&(p, _)| known(p)) { self.prior[k] } else { leak };
        let mut lo = (p_k / (1.0 - p_k)).ln();
        for &(c, _) in graph.children(k) {
            // Flipping k only matters to a child whose other prerequisites are all known.
            if graph.parents(c).iter().all(|&(p, _)| p == k || known(p)) {
                let pc = self.prior[c];
                lo += if known(c) { (pc / leak).ln() } else { ((1.0 - pc) / (1.0 - leak)).ln() };
            }
        }
        lo += f64::from(self.right[k]) * ((1.0 - slip) / guess).ln();
        lo += f64::from(self.wrong[k]) * (slip / (1.0 - guess)).ln();
        lo + self.picked[k]
    }

    /// Gibbs sweeps on the full posterior, to separate resampled duplicates.
    fn rejuvenate(&mut self, graph: &KcGraph, cfg: &DiagCfg) {
        let n = graph.len();
        for i in 0..self.particles.len() {
            let mut x = self.particles[i];
            for sweep in 0..cfg.sweeps {
                for j in 0..n {
                    let k = if sweep % 2 == 0 { graph.topo()[j] } else { graph.topo()[n - 1 - j] };
                    let p = 1.0 / (1.0 + (-self.log_odds(graph, cfg, x, k)).exp());
                    if self.rng.chance(p) {
                        x |= 1 << k;
                    } else {
                        x &= !(1 << k);
                    }
                }
            }
            self.particles[i] = x;
        }
    }

    fn refresh_marginals(&mut self) {
        let sum: f64 = self.weights.iter().sum();
        let mut acc = vec![0.0f64; self.marginal.len()];
        for (x, w) in self.particles.iter().zip(&self.weights) {
            let mut bits = *x;
            while bits != 0 {
                acc[bits.trailing_zeros() as usize] += w;
                bits &= bits - 1;
            }
        }
        for (m, a) in self.marginal.iter_mut().zip(acc) {
            *m = (a / sum) as f32;
        }
    }

    /// Mutual information, in bits, between the answer to a question on a KC
    /// with marginal `f` and the knowledge state.
    pub fn information(cfg: &DiagCfg, f: f64) -> f64 {
        let (slip, guess) = (f64::from(cfg.slip), f64::from(cfg.guess));
        let p_right = f * (1.0 - slip) + (1.0 - f) * guess;
        entropy(p_right) - f * entropy(slip) - (1.0 - f) * entropy(guess)
    }

    pub fn settled(&self, cfg: &DiagCfg) -> bool {
        self.asked >= cfg.max_questions || (0..self.marginal.len()).all(|k| !self.open(cfg, k))
    }

    /// The most informative KC to ask about, or `None` when placement is done.
    pub fn next_question(&self, cfg: &DiagCfg) -> Option<Kc> {
        if self.settled(cfg) {
            return None;
        }
        (0..self.marginal.len())
            .filter(|&k| self.open(cfg, k))
            .map(|k| (k, Self::information(cfg, f64::from(self.marginal[k]))))
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
            .map(|(k, _)| k)
    }
}

/// Exact posterior marginals by enumerating every knowledge state. For tests.
pub fn exact_marginals(graph: &KcGraph, cfg: &DiagCfg, observations: &[(Kc, bool)]) -> Vec<f64> {
    let written: Vec<(Kc, bool, u8)> = observations.iter().map(|&(k, right)| (k, right, 0)).collect();
    exact_marginals_among(graph, cfg, &written)
}

/// As [`exact_marginals`], with how many options each answer was picked from.
pub fn exact_marginals_among(graph: &KcGraph, cfg: &DiagCfg, observations: &[(Kc, bool, u8)]) -> Vec<f64> {
    let n = graph.len();
    assert!(n <= 20, "enumeration is exponential");
    let prior = structural_prior(graph);
    let (leak, slip) = (f64::from(cfg.leak), f64::from(cfg.slip));
    let mut marg = vec![0.0; n];
    let mut z = 0.0;
    for x in 0u32..(1 << n) {
        let known = |j: Kc| x >> j & 1 == 1;
        let mut w = 1.0;
        for k in 0..n {
            let p = if graph.parents(k).iter().all(|&(p, _)| known(p)) { prior[k] } else { leak };
            w *= if known(k) { p } else { 1.0 - p };
        }
        for &(k, right, options) in observations {
            let guess = cfg.guess_among(options);
            w *= match (known(k), right) {
                (true, true) => 1.0 - slip,
                (true, false) => slip,
                (false, true) => guess,
                (false, false) => 1.0 - guess,
            };
        }
        z += w;
        for (k, m) in marg.iter_mut().enumerate() {
            if known(k) {
                *m += w;
            }
        }
    }
    marg.iter().map(|m| m / z).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Edge;

    fn chain(n: usize) -> KcGraph {
        let edges: Vec<Edge> = (1..n).map(|k| Edge { prereq: k - 1, dependent: k, weight: 0.5 }).collect();
        KcGraph::new(n, &edges).unwrap()
    }

    fn diamondish() -> KcGraph {
        let e = |a, b| Edge { prereq: a, dependent: b, weight: 0.5 };
        KcGraph::new(9, &[e(0, 2), e(1, 2), e(2, 3), e(2, 4), e(3, 5), e(4, 5), e(1, 6), e(6, 7), e(5, 8), e(7, 8)]).unwrap()
    }

    #[test]
    fn chain_prior_is_uniform_over_the_cutoff() {
        let g = chain(7);
        let cfg = DiagCfg { leak: 1e-9, ..DiagCfg::default() };
        let m = exact_marginals(&g, &cfg, &[]);
        for (k, m) in m.iter().enumerate() {
            assert!((m - (7 - k) as f64 / 8.0).abs() < 1e-6, "kc {k}: {m}");
        }
    }

    #[test]
    fn sampler_matches_exact_enumeration() {
        let cfg = DiagCfg { particles: 40_000, ..DiagCfg::default() };
        let cases: Vec<(KcGraph, Vec<(Kc, bool)>)> = vec![
            (chain(8), vec![]),
            (chain(8), vec![(4, true), (6, false)]),
            (chain(8), vec![(3, false), (1, true), (2, true)]),
            (diamondish(), vec![]),
            (diamondish(), vec![(5, true), (7, false)]),
            (diamondish(), vec![(2, false), (6, true), (6, true)]),
            (diamondish(), vec![(8, true)]),
            // Enough answers to force several resample-and-refresh rounds.
            (diamondish(), vec![(4, true), (6, false), (5, false), (3, true), (0, true), (5, true), (7, false), (8, false)]),
            (chain(8), vec![(4, true), (6, false), (5, true), (5, false), (5, true), (6, true), (7, false)]),
        ];
        for (i, (g, obs)) in cases.iter().enumerate() {
            let mut d = Diagnostic::new(g, &cfg, 7 + i as u64);
            for &(k, right) in obs {
                d.observe(g, &cfg, k, right, 0);
            }
            let exact = exact_marginals(g, &cfg, obs);
            for k in 0..g.len() {
                let err = (f64::from(d.marginal(k)) - exact[k]).abs();
                assert!(err < 0.015, "case {i} kc {k}: sampled {} exact {}", d.marginal(k), exact[k]);
            }
            // The shipped configuration, which uses fewer chains.
            let cfg = DiagCfg::default();
            let mut d = Diagnostic::new(g, &cfg, 99 + i as u64);
            for &(k, right) in obs {
                d.observe(g, &cfg, k, right, 0);
            }
            for k in 0..g.len() {
                let err = (f64::from(d.marginal(k)) - exact[k]).abs();
                assert!(err < 0.04, "default cfg, case {i} kc {k}: sampled {} exact {}", d.marginal(k), exact[k]);
            }
        }
    }

    #[test]
    fn an_answer_picked_from_options_counts_for_less_than_one_written() {
        let (g, cfg) = (chain(8), DiagCfg { particles: 40_000, ..DiagCfg::default() });
        let belief = |obs: &[(Kc, bool, u8)]| {
            let mut d = Diagnostic::new(&g, &cfg, 11);
            for &(k, right, options) in obs {
                d.observe(&g, &cfg, k, right, options);
            }
            let exact = exact_marginals_among(&g, &cfg, obs);
            for k in 0..g.len() {
                assert!((f64::from(d.marginal(k)) - exact[k]).abs() < 0.015, "{obs:?} kc {k}: sampled {} exact {}", d.marginal(k), exact[k]);
            }
            d.marginal(5)
        };
        let (prior, written, picked) = (belief(&[]), belief(&[(5, true, 0)]), belief(&[(5, true, 4)]));
        assert!(prior < picked && picked < written, "{prior} {picked} {written}");
        // Enough picks to force a resample, so the refresh has to weigh them too.
        belief(&[(5, true, 4), (6, false, 4), (2, true, 4), (5, true, 4), (6, false, 0), (3, true, 4), (7, false, 4)]);
        // A wrong pick is as telling as a wrong written answer, near enough: it was not luck.
        assert!(belief(&[(5, false, 4)]) < prior);
        assert_eq!((cfg.guess_among(0), cfg.guess_among(4), cfg.guess_among(1)), (f64::from(cfg.guess), 0.25, 0.5));
    }

    #[test]
    fn first_question_on_a_chain_is_the_middle() {
        let g = chain(15);
        let cfg = DiagCfg::default();
        let d = Diagnostic::new(&g, &cfg, 1);
        let q = d.next_question(&cfg).unwrap();
        assert!((6..=8).contains(&q), "asked {q}");
    }
}

