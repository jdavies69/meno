//! Calibration of predicted recall, agreement between raters, and a paired
//! bootstrap for comparing policies.

use crate::rng::Rng;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Bin {
    pub lo: f64,
    pub hi: f64,
    pub n: usize,
    pub mean_predicted: f64,
    pub observed: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Calibration {
    pub n: usize,
    pub mean_predicted: f64,
    pub observed: f64,
    pub log_loss: f64,
    /// Log loss of always predicting the observed recall rate. A model that
    /// does not beat this knows nothing about which reviews are at risk.
    pub baseline_log_loss: f64,
    /// Root mean squared gap between predicted and observed recall across
    /// equal-width bins of predicted recall, weighted by bin size.
    pub rmse_bins: f64,
    pub bins: Vec<Bin>,
}

pub fn log_loss(pairs: &[(f64, bool)]) -> f64 {
    let total: f64 = pairs
        .iter()
        .map(|&(p, y)| {
            let p = p.clamp(1e-4, 1.0 - 1e-4);
            if y { -p.ln() } else { -(1.0 - p).ln() }
        })
        .sum();
    total / pairs.len().max(1) as f64
}

/// `pairs` are (predicted probability of recall, whether it was recalled).
pub fn calibration(pairs: &[(f64, bool)], bins: usize) -> Option<Calibration> {
    if pairs.is_empty() || bins == 0 {
        return None;
    }
    let n = pairs.len();
    let mut acc = vec![(0.0f64, 0usize, 0usize); bins];
    for &(p, y) in pairs {
        let b = ((p * bins as f64) as usize).min(bins - 1);
        acc[b].0 += p;
        acc[b].1 += usize::from(y);
        acc[b].2 += 1;
    }
    let observed = pairs.iter().filter(|p| p.1).count() as f64 / n as f64;
    let out: Vec<Bin> = acc
        .iter()
        .enumerate()
        .filter(|(_, a)| a.2 > 0)
        .map(|(i, a)| Bin {
            lo: i as f64 / bins as f64,
            hi: (i + 1) as f64 / bins as f64,
            n: a.2,
            mean_predicted: a.0 / a.2 as f64,
            observed: a.1 as f64 / a.2 as f64,
        })
        .collect();
    let sq: f64 = out.iter().map(|b| b.n as f64 * (b.mean_predicted - b.observed).powi(2)).sum();
    Some(Calibration {
        n,
        mean_predicted: pairs.iter().map(|p| p.0).sum::<f64>() / n as f64,
        observed,
        log_loss: log_loss(pairs),
        baseline_log_loss: log_loss(&pairs.iter().map(|&(_, y)| (observed, y)).collect::<Vec<_>>()),
        rmse_bins: (sq / n as f64).sqrt(),
        bins: out,
    })
}

/// Cohen's kappa for two raters assigning one of `k` categories to each item.
/// Returns `None` when there is nothing to compare or when chance agreement is
/// total (both raters used a single category).
pub fn cohens_kappa(a: &[usize], b: &[usize], k: usize) -> Option<f64> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let n = a.len() as f64;
    let (mut ca, mut cb, mut agree) = (vec![0.0; k], vec![0.0; k], 0.0);
    for (&x, &y) in a.iter().zip(b) {
        ca[x] += 1.0;
        cb[y] += 1.0;
        if x == y {
            agree += 1.0;
        }
    }
    let po = agree / n;
    let pe: f64 = (0..k).map(|i| ca[i] / n * cb[i] / n).sum();
    if (1.0 - pe).abs() < 1e-12 { None } else { Some((po - pe) / (1.0 - pe)) }
}

/// Mean of paired differences with a percentile bootstrap interval.
pub fn bootstrap_mean_ci(diffs: &[f64], iters: usize, level: f64, rng: &mut Rng) -> (f64, f64, f64) {
    let n = diffs.len();
    let mean = diffs.iter().sum::<f64>() / n as f64;
    let mut means: Vec<f64> =
        (0..iters).map(|_| (0..n).map(|_| diffs[rng.below(n)]).sum::<f64>() / n as f64).collect();
    means.sort_by(f64::total_cmp);
    let tail = (1.0 - level) / 2.0;
    let at = |q: f64| means[((q * iters as f64) as usize).min(iters - 1)];
    (mean, at(tail), at(1.0 - tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kappa_matches_a_worked_example() {
        // Agreement table [[20, 5], [10, 15]]: po = 0.7, pe = 0.5, kappa = 0.4.
        let mut a = Vec::new();
        let mut b = Vec::new();
        for (x, y, n) in [(0, 0, 20), (0, 1, 5), (1, 0, 10), (1, 1, 15)] {
            a.extend(std::iter::repeat_n(x, n));
            b.extend(std::iter::repeat_n(y, n));
        }
        assert!((cohens_kappa(&a, &b, 2).unwrap() - 0.4).abs() < 1e-12);
        assert_eq!(cohens_kappa(&a, &a, 2), Some(1.0));
        assert_eq!(cohens_kappa(&[0, 0], &[0, 0], 2), None);
    }

    #[test]
    fn a_perfectly_calibrated_predictor_has_no_bin_error() {
        // 100 predictions of 0.8, 80 recalled; 100 of 0.3, 30 recalled.
        let mut pairs = Vec::new();
        for i in 0..100 {
            pairs.push((0.8, i < 80));
            pairs.push((0.3, i < 30));
        }
        let c = calibration(&pairs, 10).unwrap();
        assert!(c.rmse_bins < 1e-12);
        assert!(c.log_loss < c.baseline_log_loss);
        assert!((c.observed - 0.55).abs() < 1e-12);
    }

    #[test]
    fn an_overconfident_predictor_is_penalised() {
        let pairs: Vec<(f64, bool)> = (0..100).map(|i| (0.95, i < 60)).collect();
        let c = calibration(&pairs, 10).unwrap();
        assert!((c.rmse_bins - 0.35).abs() < 1e-9);
        assert!(c.log_loss > c.baseline_log_loss);
    }
}
