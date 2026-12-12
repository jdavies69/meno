use crate::evidence::{Attempt, Correctness, Evidence};
use crate::graph::{Kc, KcGraph};
use crate::memory::{DAY_MS, Ts};
use crate::rng::Rng;

#[derive(Clone, Debug)]
pub struct LearnerCfg {
    /// P(a known, available KC is still answered wrongly).
    pub slip: f64,
    /// P(an unavailable KC is answered rightly).
    pub guess: f64,
    /// How much of the engine's assumed implicit practice really happens.
    /// 1.0 means prerequisites are exercised exactly as the edge weights say.
    pub transfer: f64,
    /// Days to 90% recall just after first being taught, at ease 1.
    pub h0: f64,
    /// P(a KC is known at the start | its prerequisites are known).
    pub prior_known: f64,
    pub misconception_rate: f64,
}

impl Default for LearnerCfg {
    fn default() -> Self {
        Self { slip: 0.05, guess: 0.02, transfer: 1.0, h0: 0.4, prior_known: 0.6, misconception_rate: 0.15 }
    }
}

#[derive(Clone, Debug)]
pub struct TrueKc {
    pub known: bool,
    /// Days until recall falls to 90%.
    pub h: f64,
    pub last: Ts,
    pub ease: f64,
    pub misconception: bool,
}

/// Where in an episode a question falls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ctx {
    First,
    AfterVague,
    AfterWrong,
    Retest,
}

#[derive(Clone, Debug)]
pub struct Learner {
    pub cfg: LearnerCfg,
    pub kcs: Vec<TrueKc>,
    rng: Rng,
}

impl Learner {
    pub fn new(graph: &KcGraph, cfg: LearnerCfg, start: Ts, mut rng: Rng) -> Self {
        let mut kcs: Vec<TrueKc> = Vec::with_capacity(graph.len());
        let mut known = vec![false; graph.len()];
        for &k in graph.topo() {
            known[k] = graph.parents(k).iter().all(|&(p, _)| known[p]) && rng.chance(cfg.prior_known);
        }
        for &is_known in &known {
            kcs.push(TrueKc {
                known: is_known,
                h: (rng.range(5f64.ln(), 60f64.ln())).exp(),
                last: start - (rng.range(0.0, 10.0) * DAY_MS) as Ts,
                ease: rng.range(0.6, 1.4),
                misconception: rng.chance(cfg.misconception_rate),
            });
        }
        Self { cfg, kcs, rng }
    }

    /// Probability that `k` itself can be retrieved at `now`.
    pub fn availability(&self, k: Kc, now: Ts) -> f64 {
        let kc = &self.kcs[k];
        if !kc.known {
            return 0.0;
        }
        0.9f64.powf((now - kc.last).max(0) as f64 / DAY_MS / kc.h)
    }

    /// Probability of answering a transfer question on `k`, which needs `k` and,
    /// in proportion to the edge weights, its prerequisites.
    pub fn p_pass(&self, graph: &KcGraph, k: Kc, now: Ts) -> f64 {
        let support: f64 =
            graph.parents(k).iter().map(|&(p, w)| 1.0 - f64::from(w) * (1.0 - self.availability(p, now))).product();
        self.availability(k, now) * support
    }

    /// Mean probability of passing a transfer question, over the course.
    pub fn mastery(&self, graph: &KcGraph, now: Ts) -> f64 {
        (0..graph.len()).map(|k| self.p_pass(graph, k, now)).sum::<f64>() / graph.len() as f64
    }

    /// A successful retrieval, or a fraction `f` of one. Gains are larger when
    /// recall was harder: massed repetition does little.
    fn practise(&mut self, k: Kc, now: Ts, f: f64) {
        let r = self.availability(k, now);
        let kc = &mut self.kcs[k];
        if !kc.known {
            return;
        }
        let gain = 1.0 + 4.0 * kc.ease * kc.h.powf(-0.25) * ((2.5 * (1.0 - r)).exp() - 1.0);
        kc.h *= 1.0 + f * (gain - 1.0);
        kc.last += (f * (now - kc.last).max(0) as f64) as Ts;
    }

    fn attempt(&mut self, correctness: Correctness, misconception: bool, q: f64) -> Attempt {
        let pass = correctness == Correctness::Correct;
        let chars = 120;
        let think_ms = (self.rng.range(4.0, 45.0) * (1.6 - q) * 1000.0) as u32;
        Attempt {
            evidence: Evidence {
                correctness,
                reasoning_depth: if pass && self.rng.chance(q * q) { 3 } else { 2 },
                completeness: match correctness {
                    Correctness::Correct => 1.0,
                    Correctness::Partial => 0.4,
                    Correctness::Incorrect => 0.0,
                },
                misconception: misconception.then_some(0),
                needs_narrower_probe: correctness == Correctness::Partial,
            },
            latency_ms: think_ms + chars * 250,
            answer_chars: chars,
            confidence: None,
            options: 0,
        }
    }

    pub fn answer(&mut self, graph: &KcGraph, k: Kc, ctx: Ctx, now: Ts) -> Attempt {
        let q = self.p_pass(graph, k, now);
        let (slip, guess) = (self.cfg.slip, self.cfg.guess);
        match ctx {
            Ctx::First => {
                if self.kcs[k].misconception && self.rng.chance(0.7) {
                    return self.attempt(Correctness::Incorrect, true, q);
                }
                if self.rng.chance((1.0 - slip) * q + guess * (1.0 - q)) {
                    self.practise(k, now, 1.0);
                    for &(a, c) in graph.credit(k) {
                        self.practise(a, now, f64::from(c) * self.cfg.transfer);
                    }
                    self.attempt(Correctness::Correct, false, q)
                } else if self.rng.chance(0.4 * q.sqrt()) {
                    self.attempt(Correctness::Partial, false, q)
                } else {
                    self.attempt(Correctness::Incorrect, false, q)
                }
            }
            Ctx::AfterVague => {
                if self.rng.chance((0.4 + 0.6 * q).min(0.9)) {
                    self.practise(k, now, 0.5);
                    self.attempt(Correctness::Correct, false, q)
                } else {
                    self.attempt(Correctness::Partial, false, q)
                }
            }
            Ctx::AfterWrong => {
                // A probe that exposes the contradiction sometimes dislodges a misconception.
                if self.kcs[k].misconception && self.rng.chance(0.5) {
                    self.kcs[k].misconception = false;
                }
                if self.rng.chance(0.3 * q) {
                    self.attempt(Correctness::Correct, false, q)
                } else {
                    self.attempt(Correctness::Incorrect, false, q)
                }
            }
            Ctx::Retest => {
                let p = if self.kcs[k].known { 0.92 } else { 0.08 };
                let c = if self.rng.chance(p) { Correctness::Correct } else { Correctness::Incorrect };
                self.attempt(c, false, q)
            }
        }
    }

    /// The learner is shown the answer. New material sticks only if its
    /// prerequisites are in place.
    pub fn tell(&mut self, graph: &KcGraph, k: Kc, now: Ts) {
        let own = self.availability(k, now);
        let support: f64 = graph
            .parents(k)
            .iter()
            .map(|&(p, _)| if self.availability(p, now) > 0.3 { 1.0 } else { 0.15 })
            .product();
        let stick = self.rng.chance(support);
        let cleared = self.rng.chance(0.8);
        let floor = self.cfg.h0 * self.kcs[k].ease;
        let kc = &mut self.kcs[k];
        if !kc.known {
            if stick {
                kc.known = true;
                kc.h = floor;
                kc.last = now;
            }
        } else {
            // Forgotten: relearning is faster than learning but stability is lost.
            if own < 0.5 {
                kc.h = (kc.h * 0.4).max(floor);
            }
            kc.last = now;
        }
        if cleared {
            kc.misconception = false;
        }
    }
}
