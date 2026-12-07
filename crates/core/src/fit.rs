//! Fitting FSRS parameters to a learner's own explicit review history.

use crate::graph::Kc;
use crate::memory::{DAY_MS, Ts};
use crate::state::ReviewRecord;
use fsrs::{ComputeParametersInput, FSRS, FSRSItem, FSRSReview};
use std::collections::BTreeMap;

/// One training item per explicit review after a KC's first, each carrying the
/// history before it. Implicit credit is not in here: FSRS is fitted to what
/// was observed.
pub fn training_items(records: &[ReviewRecord]) -> (Vec<FSRSItem>, Vec<i64>) {
    let mut by_kc: BTreeMap<Kc, Vec<(Ts, u32)>> = BTreeMap::new();
    for r in records {
        by_kc.entry(r.kc).or_default().push((r.ts, r.rating as u32));
    }
    // (time of the review, kc, history up to and including it)
    let mut items: Vec<(Ts, Kc, FSRSItem)> = Vec::new();
    for (kc, mut revs) in by_kc {
        revs.sort_by_key(|r| r.0);
        let mut history: Vec<FSRSReview> = Vec::new();
        for (i, &(ts, rating)) in revs.iter().enumerate() {
            let delta_t = if i == 0 { 0.0 } else { ((ts - revs[i - 1].0) as f64 / DAY_MS) as f32 };
            history.push(FSRSReview { rating, delta_t });
            if i > 0 {
                items.push((ts, kc, FSRSItem { reviews: history.clone() }));
            }
        }
    }
    // Oldest first: the optimiser weights recent reviews more.
    items.sort_by_key(|i| (i.0, i.1));
    let ids = items.iter().map(|i| i.1 as i64).collect();
    (items.into_iter().map(|i| i.2).collect(), ids)
}

#[derive(Clone, Copy, Debug)]
pub struct FsrsEval {
    pub log_loss: f32,
    /// RMSE (bins) as the FSRS project defines it.
    pub rmse_bins: f32,
}

pub fn evaluate(params: &[f32], items: &[FSRSItem]) -> Result<FsrsEval, String> {
    let fsrs = FSRS::new(params).map_err(|e| e.to_string())?;
    let e = fsrs.evaluate(items.to_vec(), |_| true).map_err(|e| e.to_string())?;
    Ok(FsrsEval { log_loss: e.log_loss, rmse_bins: e.rmse_bins })
}

/// Fit parameters. Fails if there is too little history to fit.
pub fn optimise(items: Vec<FSRSItem>, card_ids: Vec<i64>) -> Result<Vec<f32>, String> {
    fsrs::compute_parameters(ComputeParametersInput { train_set: items, card_ids: Some(card_ids), ..Default::default() })
        .map_err(|e| e.to_string())
}
