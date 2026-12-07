use crate::graph::Edge;
use crate::rng::Rng;

/// A random layered course of `n` KCs. Indices are in topological order, as
/// the sections of a document would be.
pub fn layered(n: usize, layers: usize, rng: &mut Rng) -> Vec<Edge> {
    let layer = |k: usize| k * layers / n;
    let mut edges: Vec<Edge> = Vec::new();
    for k in 0..n {
        let l = layer(k);
        if l == 0 {
            continue;
        }
        let parents = 1 + usize::from(rng.chance(0.5));
        for _ in 0..parents {
            // Mostly the layer below, sometimes two below.
            let from = if l >= 2 && rng.chance(0.25) { l - 2 } else { l - 1 };
            let pool: Vec<usize> = (0..k).filter(|&j| layer(j) == from).collect();
            let p = pool[rng.below(pool.len())];
            if edges.iter().any(|e| e.prereq == p && e.dependent == k) {
                continue;
            }
            // Some prerequisites are needed to learn a KC but are not exercised by it.
            let weight = if rng.chance(0.15) { 0.0 } else { rng.range(0.3, 0.9) as f32 };
            edges.push(Edge { prereq: p, dependent: k, weight });
        }
    }
    edges
}
