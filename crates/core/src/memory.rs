//! FSRS memory state per knowledge component, and fractional repetitions.

use fsrs::{FSRS, MemoryState};
use serde::{Deserialize, Serialize};

/// Milliseconds since the Unix epoch. The engine never reads a clock.
pub type Ts = i64;

pub const DAY_MS: f64 = 86_400_000.0;

pub fn days_between(from: Ts, to: Ts) -> f64 {
    (to - from).max(0) as f64 / DAY_MS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rating {
    Again = 1,
    Hard = 2,
    Good = 3,
    Easy = 4,
}

impl Rating {
    pub fn recalled(self) -> bool {
        self != Rating::Again
    }
}

/// FSRS-7 memory state anchored at the time it was last updated.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mem {
    pub s: f32,
    pub d: f32,
    pub sf: f32,
    pub last: Ts,
}

impl Mem {
    fn state(&self) -> MemoryState {
        MemoryState { stability: self.s, difficulty: self.d, stability_fast: self.sf }
    }
}

#[derive(Clone, Debug)]
pub struct MemoryModel {
    fsrs: FSRS,
    params: Vec<f32>,
}

impl MemoryModel {
    /// An empty slice selects the crate's FSRS-7 defaults.
    pub fn new(params: &[f32]) -> Result<Self, String> {
        let fsrs = FSRS::new(params).map_err(|e| format!("invalid FSRS parameters: {e}"))?;
        let params = if params.is_empty() { fsrs::DEFAULT_PARAMETERS.to_vec() } else { params.to_vec() };
        Ok(Self { fsrs, params })
    }

    pub fn params(&self) -> &[f32] {
        &self.params
    }

    /// Probability of recall at `now`.
    pub fn retrievability(&self, m: &Mem, now: Ts) -> f64 {
        f64::from(self.fsrs.current_retrievability(m.state(), days_between(m.last, now) as f32))
    }

    /// The state after an explicit review at `now`.
    pub fn review(&self, m: Option<&Mem>, rating: Rating, now: Ts) -> Mem {
        let elapsed = m.map_or(0.0, |m| days_between(m.last, now) as f32);
        let next = self
            .fsrs
            .next_states_with_elapsed_days(m.map(Mem::state), 0.9, elapsed)
            .expect("FSRS states built by this module are finite");
        let s = match rating {
            Rating::Again => next.again,
            Rating::Hard => next.hard,
            Rating::Good => next.good,
            Rating::Easy => next.easy,
        }
        .memory;
        Mem { s: s.stability, d: s.difficulty, sf: s.stability_fast, last: now }
    }

    /// The state after a fraction `c` of a successful repetition at `now`.
    ///
    /// `c = 1` is exactly `review(Good)`; `c = 0` returns the state unchanged.
    /// In between, stabilities move geometrically, difficulty linearly, and the
    /// anchor moves a fraction `c` of the way to `now`.
    pub fn fractional(&self, m: &Mem, c: f32, now: Ts) -> Mem {
        let c = c.clamp(0.0, 1.0);
        if c == 0.0 || now <= m.last {
            return *m;
        }
        let full = self.review(Some(m), Rating::Good, now);
        if c == 1.0 {
            return full;
        }
        let geo = |a: f32, b: f32| ((1.0 - c) * a.ln() + c * b.ln()).exp();
        Mem {
            s: geo(m.s, full.s),
            d: m.d + c * (full.d - m.d),
            sf: geo(m.sf, full.sf),
            last: m.last + (f64::from(c) * (now - m.last) as f64).round() as Ts,
        }
    }

    /// When retrievability will have fallen to `target`.
    pub fn due_at(&self, m: &Mem, target: f32) -> Ts {
        let days = self.fsrs.interval_at_retrievability(m.state(), target);
        m.last + (f64::from(days) * DAY_MS).round() as Ts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    const DAY: Ts = 86_400_000;

    fn model() -> MemoryModel {
        MemoryModel::new(&[]).unwrap()
    }

    /// A plausible state reached by a random review history.
    fn random_mem(m: &MemoryModel, rng: &mut Rng) -> (Mem, Ts) {
        let mut now = 0;
        let mut mem = m.review(None, [Rating::Hard, Rating::Good, Rating::Easy][rng.below(3)], now);
        for _ in 0..rng.below(6) {
            now += (rng.range(0.01, 30.0) * DAY as f64) as Ts;
            let rating = if rng.chance(0.15) { Rating::Again } else { Rating::Good };
            mem = m.review(Some(&mem), rating, now);
        }
        (mem, now)
    }

    #[test]
    fn fractional_endpoints_are_exact() {
        let m = model();
        let mut rng = Rng::new(1);
        for _ in 0..200 {
            let (mem, t) = random_mem(&m, &mut rng);
            let now = t + (rng.range(0.1, 40.0) * DAY as f64) as Ts;
            assert_eq!(m.fractional(&mem, 0.0, now), mem);
            assert_eq!(m.fractional(&mem, 1.0, now), m.review(Some(&mem), Rating::Good, now));
        }
    }

    #[test]
    fn fractional_credit_is_monotone_and_bounded() {
        let m = model();
        let mut rng = Rng::new(2);
        for _ in 0..500 {
            let (mem, t) = random_mem(&m, &mut rng);
            let now = t + (rng.range(0.1, 40.0) * DAY as f64) as Ts;
            let later = now + (rng.range(0.5, 60.0) * DAY as f64) as Ts;
            let mut prev_now = m.retrievability(&mem, now);
            let mut prev_later = m.retrievability(&mem, later);
            let full = m.review(Some(&mem), Rating::Good, now);
            for step in 1..=10 {
                let c = step as f32 / 10.0;
                let f = m.fractional(&mem, c, now);
                let (r_now, r_later) = (m.retrievability(&f, now), m.retrievability(&f, later));
                assert!(r_now >= prev_now - 1e-4, "more credit lowered recall now: {mem:?} c={c}");
                assert!(r_later >= prev_later - 1e-4, "more credit lowered recall later: {mem:?} c={c}");
                assert!(r_later <= m.retrievability(&full, later) + 1e-4, "credit exceeded a full review");
                assert!(f.s.is_finite() && f.sf.is_finite() && f.s > 0.0 && f.sf > 0.0);
                prev_now = r_now;
                prev_later = r_later;
            }
        }
    }

    #[test]
    fn due_time_matches_target_retrievability() {
        let m = model();
        let mem = m.review(None, Rating::Good, 0);
        let due = m.due_at(&mem, 0.9);
        assert!((m.retrievability(&mem, due) - 0.9).abs() < 2e-3);
        assert!(m.retrievability(&mem, due + 10 * DAY) < 0.9);
    }
}
