//! Fitting FSRS parameters to a learner's own explicit review history.

use crate::memory::days_between;
use crate::state::ReviewRecord;
use fsrs::{ComputeParametersInput, FSRS, FSRSItem, FSRSReview};
use std::collections::BTreeMap;

/// One training item per explicit review after a KC's first, each carrying the
/// history before it. Implicit credit is not in here: FSRS is fitted to what
/// was observed.
pub fn training_items(records: &[ReviewRecord]) -> (Vec<FSRSItem>, Vec<i64>) {
    // Replay order is causal. Sorting by device time could train on a later
    // answer before the one it followed, including across different cards.
    let mut by_kc = BTreeMap::new();
    let mut items = Vec::new();
    let mut ids = Vec::new();
    for r in records {
        let (last, history) = by_kc.entry(r.kc).or_insert_with(|| (r.ts, Vec::new()));
        history.push(FSRSReview { rating: r.rating as u32, delta_t: days_between(*last, r.ts) as f32 });
        *last = r.ts;
        if history.len() > 1 {
            items.push(FSRSItem { reviews: history.clone() });
            ids.push(r.kc as i64);
        }
    }
    (items, ids)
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
