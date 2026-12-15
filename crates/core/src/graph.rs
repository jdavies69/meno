//! The prerequisite DAG over knowledge components.

use petgraph::algo::toposort;
use petgraph::graph::DiGraph;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

/// Dense index of a knowledge component within its course.
pub type Kc = usize;

/// Transitive credit below this is not worth applying.
pub const MIN_CREDIT: f32 = 0.05;

/// `prereq` must be learned before `dependent`; a successful repetition of
/// `dependent` exercises `prereq` by the fraction `weight`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub prereq: Kc,
    pub dependent: Kc,
    pub weight: f32,
}

#[derive(Debug, PartialEq)]
pub enum GraphError {
    Cycle { through: Kc },
    OutOfRange { edge: usize },
    BadWeight { edge: usize },
    SelfLoop { edge: usize },
}

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cycle { through } => write!(f, "prerequisite cycle through KC {through}"),
            Self::OutOfRange { edge } => write!(f, "edge {edge} names a KC that does not exist"),
            Self::BadWeight { edge } => write!(f, "edge {edge} has a weight outside [0, 1]"),
            Self::SelfLoop { edge } => write!(f, "edge {edge} makes a KC its own prerequisite"),
        }
    }
}

impl std::error::Error for GraphError {}

#[derive(Clone, Debug)]
pub struct KcGraph {
    n: usize,
    parents: Vec<Vec<(Kc, f32)>>,
    children: Vec<Vec<(Kc, f32)>>,
    topo: Vec<Kc>,
    /// For each KC, its ancestors with the transitive encompassing weight.
    credit: Vec<Vec<(Kc, f32)>>,
}

impl KcGraph {
    pub fn new(n: usize, edges: &[Edge]) -> Result<Self, GraphError> {
        let mut g = DiGraph::<(), f32>::with_capacity(n, edges.len());
        let nodes: Vec<_> = (0..n).map(|_| g.add_node(())).collect();
        let mut parents = vec![Vec::new(); n];
        let mut children = vec![Vec::new(); n];
        for (i, e) in edges.iter().enumerate() {
            if e.prereq >= n || e.dependent >= n {
                return Err(GraphError::OutOfRange { edge: i });
            }
            if e.prereq == e.dependent {
                return Err(GraphError::SelfLoop { edge: i });
            }
            if !(0.0..=1.0).contains(&e.weight) {
                return Err(GraphError::BadWeight { edge: i });
            }
            g.add_edge(nodes[e.prereq], nodes[e.dependent], e.weight);
            parents[e.dependent].push((e.prereq, e.weight));
            children[e.prereq].push((e.dependent, e.weight));
        }
        // petgraph finds the cycle; the order itself is computed below so that it
        // is the smallest-index-first one. With no edges that is 0, 1, 2, ..., the
        // order the source presented the material in.
        toposort(&g, None).map_err(|c| GraphError::Cycle { through: c.node_id().index() })?;
        let mut indegree: Vec<usize> = parents.iter().map(Vec::len).collect();
        let mut ready: BinaryHeap<Reverse<Kc>> = (0..n).filter(|&k| indegree[k] == 0).map(Reverse).collect();
        let mut topo: Vec<Kc> = Vec::with_capacity(n);
        while let Some(Reverse(k)) = ready.pop() {
            topo.push(k);
            for &(c, _) in &children[k] {
                indegree[c] -= 1;
                if indegree[c] == 0 {
                    ready.push(Reverse(c));
                }
            }
        }
        for list in parents.iter_mut().chain(children.iter_mut()) {
            list.sort_by_key(|a| a.0);
        }

        // Max-product path weight to every ancestor, parents before children.
        let mut credit: Vec<BTreeMap<Kc, f32>> = vec![BTreeMap::new(); n];
        for &k in &topo {
            let mut acc: BTreeMap<Kc, f32> = BTreeMap::new();
            for &(p, w) in &parents[k] {
                let direct = acc.entry(p).or_insert(0.0);
                *direct = direct.max(w);
                for (&a, &c) in &credit[p] {
                    let via = acc.entry(a).or_insert(0.0);
                    *via = via.max(w * c);
                }
            }
            acc.retain(|_, c| *c >= MIN_CREDIT);
            credit[k] = acc;
        }

        Ok(Self {
            n,
            parents,
            children,
            topo,
            credit: credit.into_iter().map(|m| m.into_iter().collect()).collect(),
        })
    }

    /// The graph of the first `n` KCs alone, with the edges among them.
    pub fn prefix(&self, n: usize) -> Self {
        let n = n.min(self.n);
        let edges: Vec<Edge> = (0..n)
            .flat_map(|d| self.parents[d].iter().filter(move |&&(p, _)| p < n).map(move |&(p, w)| Edge { prereq: p, dependent: d, weight: w }))
            .collect();
        Self::new(n, &edges).expect("part of an acyclic graph is acyclic")
    }

    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    pub fn parents(&self, k: Kc) -> &[(Kc, f32)] {
        &self.parents[k]
    }

    pub fn children(&self, k: Kc) -> &[(Kc, f32)] {
        &self.children[k]
    }

    /// Prerequisites before dependents.
    pub fn topo(&self) -> &[Kc] {
        &self.topo
    }

    /// Ancestors of `k` that a repetition of `k` exercises, with the fraction.
    pub fn credit(&self, k: Kc) -> &[(Kc, f32)] {
        &self.credit[k]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(prereq: Kc, dependent: Kc, weight: f32) -> Edge {
        Edge { prereq, dependent, weight }
    }

    #[test]
    fn rejects_cycles_and_bad_edges() {
        assert!(matches!(
            KcGraph::new(3, &[e(0, 1, 0.5), e(1, 2, 0.5), e(2, 0, 0.5)]),
            Err(GraphError::Cycle { .. })
        ));
        assert_eq!(KcGraph::new(2, &[e(0, 5, 0.5)]).unwrap_err(), GraphError::OutOfRange { edge: 0 });
        assert_eq!(KcGraph::new(2, &[e(0, 1, 1.5)]).unwrap_err(), GraphError::BadWeight { edge: 0 });
        assert_eq!(KcGraph::new(2, &[e(1, 1, 0.5)]).unwrap_err(), GraphError::SelfLoop { edge: 0 });
    }

    #[test]
    fn topo_puts_prerequisites_first() {
        let g = KcGraph::new(4, &[e(2, 0, 1.0), e(0, 3, 1.0), e(1, 3, 1.0)]).unwrap();
        let pos: Vec<usize> = (0..4).map(|k| g.topo().iter().position(|&x| x == k).unwrap()).collect();
        assert!(pos[2] < pos[0] && pos[0] < pos[3] && pos[1] < pos[3]);
    }

    #[test]
    fn order_follows_the_source_where_the_graph_allows() {
        assert_eq!(KcGraph::new(4, &[]).unwrap().topo(), &[0, 1, 2, 3]);
        assert_eq!(KcGraph::new(4, &[e(3, 1, 0.5)]).unwrap().topo(), &[0, 2, 3, 1]);
    }

    #[test]
    fn transitive_credit_is_the_best_path_product() {
        // 0 -> 1 -> 3 at 0.5 * 0.8, and 0 -> 2 -> 3 at 0.9 * 0.9.
        let g = KcGraph::new(4, &[e(0, 1, 0.5), e(1, 3, 0.8), e(0, 2, 0.9), e(2, 3, 0.9)]).unwrap();
        let c: BTreeMap<_, _> = g.credit(3).iter().copied().collect();
        assert!((c[&0] - 0.81).abs() < 1e-6);
        assert!((c[&1] - 0.8).abs() < 1e-6);
        assert!((c[&2] - 0.9).abs() < 1e-6);
    }

    #[test]
    fn negligible_credit_is_dropped_and_zero_weight_gives_none() {
        let g = KcGraph::new(4, &[e(0, 1, 0.2), e(1, 2, 0.2), e(2, 3, 0.0)]).unwrap();
        assert_eq!(g.credit(2), &[(1, 0.2)]); // 0.2 * 0.2 = 0.04, below the floor
        assert!(g.credit(3).is_empty());
        assert_eq!(g.parents(3), &[(2, 0.0)]); // still an ordering constraint
    }
}
