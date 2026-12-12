//! What the log says about the engine itself: how well it predicts, whether
//! fitted parameters would predict better, and whether replay reproduces it.

use crate::Res;
use crate::controller::{engine_for, replay};
use crate::store::{Course, Store};
use meno_core::fit::{self, FsrsEval};
use meno_core::metrics::{Calibration, calibration};
use meno_core::{Event, EventKind, Purpose, ReviewRecord, Ts};

/// Below this many review items a fit does not reliably beat the defaults.
pub const MIN_FIT_ITEMS: usize = 400;

/// Reviews the memory model made a prediction for.
pub fn predictions(records: &[ReviewRecord]) -> Vec<(f64, bool)> {
    records.iter().filter(|r| r.purpose != Purpose::Placement).filter_map(|r| r.predicted_r.map(|p| (p, r.recalled))).collect()
}

/// Reviews that changed a memory state, which is what FSRS is fitted to.
pub fn fsrs_history(records: &[ReviewRecord]) -> Vec<ReviewRecord> {
    records.iter().filter(|r| r.purpose != Purpose::Placement || r.recalled).cloned().collect()
}

pub struct CalibrationReport {
    /// Closed episodes in the log.
    pub episodes: usize,
    /// Of those, how many carried a prediction to score.
    pub scored: usize,
    /// The engine's blended predictions against what happened. `None` until
    /// there is a prediction: one exists only from a component's second review.
    pub calibration: Option<Calibration>,
    /// FSRS's own evaluation of the current parameters, with the item count.
    pub fsrs: Option<(usize, FsrsEval)>,
}

pub fn calibrate(store: &Store, course: &Course) -> Res<CalibrationReport> {
    let (_, state, records) = replay(store, course)?;
    let pairs = predictions(&records);
    let calibration = calibration(&pairs, 10);
    let fsrs = match &calibration {
        None => None,
        Some(_) => {
            let (items, _) = fit::training_items(&fsrs_history(&records));
            if items.is_empty() { None } else { Some((items.len(), fit::evaluate(state.model.params(), &items)?)) }
        }
    };
    Ok(CalibrationReport { episodes: records.len(), scored: pairs.len(), calibration, fsrs })
}

pub enum Optimised {
    /// Too little history; nothing was changed.
    TooFew { items: usize },
    /// The fitted parameters were no better; nothing was changed.
    NoBetter { items: usize, before: FsrsEval, after: FsrsEval },
    /// The fitted parameters were recorded in the event log.
    Applied { items: usize, before: FsrsEval, after: FsrsEval },
}

/// Fit FSRS parameters to this learner's reviews and, if they predict the
/// same reviews better, record them as an event.
pub fn optimise(store: &Store, course: &Course, now: Ts) -> Res<Optimised> {
    let (engine, mut state, records) = replay(store, course)?;
    let (items, ids) = fit::training_items(&fsrs_history(&records));
    if items.len() < MIN_FIT_ITEMS {
        return Ok(Optimised::TooFew { items: items.len() });
    }
    let before = fit::evaluate(state.model.params(), &items)?;
    let params = fit::optimise(items.clone(), ids)?;
    let after = fit::evaluate(&params, &items)?;
    if after.log_loss >= before.log_loss {
        return Ok(Optimised::NoBetter { items: items.len(), before, after });
    }
    let ev = Event { ts: now, kind: EventKind::ParamsSet { params } };
    engine.apply(&mut state, &ev)?;
    store.append(course.id, &ev)?;
    Ok(Optimised::Applied { items: items.len(), before, after })
}

/// Result of checking that the stored log reproduces the stored reviews.
#[derive(Debug, PartialEq)]
pub struct Verification {
    pub events: usize,
    pub reviews: usize,
}

/// Replay the log twice from nothing and compare against what was cached as
/// the session ran, including any exact pre-upgrade prefix.
pub fn verify(store: &Store, course: &Course) -> Res<Verification> {
    let engine = engine_for(course)?;
    let stored = store.events(course.id)?;
    let events: Vec<Event> = stored.iter().map(|e| e.1.clone()).collect();
    let (a, records) = engine.replay(&course.params, &events)?;
    let (b, again) = engine.replay(&course.params, &events)?;
    if a != b || records != again {
        return Err("two replays of the same log disagree".into());
    }
    let replayed: Vec<String> = records.iter().map(serde_json::to_string).collect::<Result<_, _>>()?;
    let cached: Vec<String> = store.cached_reviews(course.id)?.into_iter().map(|r| r.1).collect();
    if replayed != cached {
        // Upgraded libraries can have a prefix of cached levels computed
        // before rollback handling. Accept only an exact old replay up to
        // the last mismatch followed by an exact current suffix. No writes.
        if cached.len() == replayed.len() {
            let end = replayed.iter().zip(&cached).rposition(|(a, b)| a != b).unwrap() + 1;
            let old = engine.legacy_clock_reviews(&course.params, &events)?;
            let prefix: Vec<_> = old.iter().take(end).map(serde_json::to_string).collect::<Result<_, _>>()?;
            if prefix == cached[..end] {
                return Ok(Verification { events: events.len(), reviews: records.len() });
            }
        }
        let at = replayed.iter().zip(&cached).position(|(x, y)| x != y).unwrap_or(replayed.len().min(cached.len()));
        return Err(format!("replay produced {} reviews, the cache has {}; first difference at review {at}", replayed.len(), cached.len()).into());
    }
    Ok(Verification { events: events.len(), reviews: records.len() })
}
