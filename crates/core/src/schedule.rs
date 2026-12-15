//! What to do next. A pure function of the state and the time.

use crate::evidence::ProbeKind;
use crate::graph::Kc;
use crate::memory::Ts;
use crate::state::{Awaiting, Engine, KcState, Mode, Purpose, State};

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Ask a question. `depth` 0 opens an episode; above 0 it is a narrower
    /// probe or, once the source has been shown, a retest.
    Probe { kc: Kc, probe: ProbeKind, depth: u8, purpose: Purpose },
    /// Show the cited source: either narrowing failed, or this is new material
    /// that placement found the learner does not have.
    Tell { kc: Kc },
    /// Nothing to do until `until`. `None` means nothing is scheduled at all.
    Idle { until: Option<Ts> },
}

/// Rotate question types so the same KC is never asked the same way twice running.
///
/// A procedure is also asked to be carried out. That comes second in its
/// rotation, so the first question on it, and any placement asks, is one
/// that can be answered without working a case through.
fn pick_kind(st: &KcState, has_parents: bool, procedure: bool) -> ProbeKind {
    if st.level >= 4 && !st.edge_pass {
        return if st.episodes.is_multiple_of(2) { ProbeKind::EdgeCase } else { ProbeKind::DevilsAdvocate };
    }
    if st.level >= 4 && !st.explain_pass {
        return ProbeKind::ExplainWhy;
    }
    let kinds: &[ProbeKind] = if has_parents { &ProbeKind::ALL } else { &ProbeKind::ALL[..4] };
    match st.episodes as usize % (kinds.len() + usize::from(procedure)) {
        1 if procedure => ProbeKind::Apply,
        i if procedure && i > 1 => kinds[i - 1],
        i => kinds[i],
    }
}

fn rotate(kind: ProbeKind) -> ProbeKind {
    let i = ProbeKind::ALL.iter().position(|&k| k == kind).unwrap_or(0);
    ProbeKind::ALL[(i + 1) % 4]
}

impl Engine {
    pub fn next_action(&self, state: &State, now: Ts) -> Action {
        // An episode that is mid-flight decides the next step by itself.
        if let Some(ep) = &state.episode {
            match ep.awaiting {
                Awaiting::Narrower => {
                    return Action::Probe { kc: ep.kc, probe: ep.probe, depth: ep.depth + 1, purpose: self.purpose(state, ep.kc) };
                }
                Awaiting::Tell => return Action::Tell { kc: ep.kc },
                Awaiting::Retest => {
                    return Action::Probe { kc: ep.kc, probe: rotate(ep.probe), depth: ep.depth + 1, purpose: self.purpose(state, ep.kc) };
                }
                // A question was shown and never answered; start afresh.
                Awaiting::Answer => {}
            }
        }
        let open = |kc: Kc, purpose: Purpose| self.open(state, kc, purpose);

        if state.mode == Mode::Placement
            && let Some(kc) = state.diag.as_ref().and_then(|d| d.next_question(&self.cfg.diag)) {
                return open(kc, Purpose::Placement);
            }
        if let Some(&kc) = state.remediation.last().and_then(|r| r.suspects.first()) {
            return open(kc, Purpose::Remediate);
        }

        // Complete independent exam checks before waiting for a spaced review.
        if state.exam && let Some(k) = state.last_kc.into_iter().chain(self.graph.topo().iter().copied()).find(|&k| {
            let st = &state.kcs[k];
            !st.aside && st.level < 4 && st.mem.is_some() && self.ready(state, k)
        }) {
            return open(k, Purpose::Review);
        }

        // Due reviews.
        let target = f64::from(self.cfg.target_r);
        let r: Vec<Option<f64>> = (0..state.kcs.len()).map(|k| state.retrievability(k, now)).collect();
        let due = |k: Kc| !state.kcs[k].aside && r[k].is_some_and(|r| r <= target);
        let rested = |k: Kc| {
            state.last_kc != Some(k)
                || state.kcs[k].last_explicit.is_none_or(|t| now - t >= self.cfg.min_repeat_gap_ms)
        };
        let mut candidates: Vec<(Kc, f64, f64)> = (0..state.kcs.len())
            .filter(|&k| due(k))
            .map(|k| {
                // A repetition of k also repeats its due ancestors, in part.
                let cover = if self.cfg.fire {
                    self.graph.credit(k).iter().filter(|&&(a, _)| due(a)).map(|&(_, c)| f64::from(c)).sum::<f64>()
                } else {
                    0.0
                };
                (k, 1.0 + cover, (target - r[k].unwrap()).abs())
            })
            .collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.2.total_cmp(&b.2)).then(a.0.cmp(&b.0)));
        let due_count = candidates.len();
        let review = candidates
            .iter()
            .find(|c| state.last_kc != Some(c.0))
            .or_else(|| candidates.iter().find(|c| rested(c.0)))
            .map(|c| c.0);

        // New material, prerequisites first.
        let fresh = self.graph.topo().iter().copied().find(|&k| state.kcs[k].mem.is_none() && !state.kcs[k].aside && self.ready(state, k));

        let introduce = |f: Kc| self.introduce(state, f);
        match (review, fresh) {
            (Some(_), Some(f)) if due_count <= self.cfg.new_gate && !state.last_was_intro => introduce(f),
            (Some(k), _) => open(k, Purpose::Review),
            (None, Some(f)) => introduce(f),
            (None, None) => {
                // Either waiting out the repeat gap, or nothing is due yet.
                let gap = candidates
                    .iter()
                    .filter_map(|c| state.kcs[c.0].last_explicit)
                    .map(|t| t + self.cfg.min_repeat_gap_ms)
                    .min();
                let next_due = (0..state.kcs.len())
                    .filter(|&k| !state.kcs[k].aside)
                    .filter_map(|k| state.due_at(k, self.cfg.target_r))
                    .filter(|&t| t > now)
                    .min();
                Action::Idle { until: gap.or(next_due) }
            }
        }
    }

    /// The first question of a new episode on `kc`.
    fn open(&self, state: &State, kc: Kc, purpose: Purpose) -> Action {
        // A question that connects to a prerequisite needs one that is being taught.
        Action::Probe { kc, probe: pick_kind(&state.kcs[kc], !self.planned_parents(state, kc).is_empty(), self.procedures.contains(&kc)), depth: 0, purpose }
    }

    /// First exposure: from the source if placement found the learner does
    /// not have it, otherwise with a question.
    fn introduce(&self, state: &State, kc: Kc) -> Action {
        if self.believed_unknown(state, kc) { Action::Tell { kc } } else { self.open(state, kc, Purpose::Introduce) }
    }

    /// The learner asked for `kc` now, out of turn. A learned KC is reviewed
    /// early, which FSRS accounts for through the elapsed time. An unlearned
    /// one is introduced only if its prerequisites are in place, and nothing
    /// is asked out of turn while placement is still measuring.
    pub fn practise(&self, state: &State, kc: Kc) -> Result<Action, &'static str> {
        let st = state.kcs.get(kc).ok_or("that component is not in the course")?;
        if st.aside {
            return Err("it is set aside; bring it back first");
        }
        if state.mode == Mode::Placement {
            return Err("placement is still running; finish or skip it first");
        }
        if st.mem.is_some() {
            Ok(self.open(state, kc, Purpose::Review))
        } else if self.ready(state, kc) {
            Ok(self.introduce(state, kc))
        } else {
            Err("its prerequisites come first")
        }
    }

    fn purpose(&self, state: &State, kc: Kc) -> Purpose {
        match &state.episode {
            Some(ep) if ep.kc == kc && ep.placement => Purpose::Placement,
            Some(ep) if ep.kc == kc && ep.remedial => Purpose::Remediate,
            Some(ep) if ep.kc == kc && ep.intro => Purpose::Introduce,
            _ => Purpose::Review,
        }
    }

    /// Every KC in the plan is at the target level.
    pub fn mastered(&self, state: &State) -> bool {
        state.kcs.iter().all(|st| st.aside || st.level >= self.cfg.mastery_level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProbeKind::*;

    #[test]
    fn only_a_procedure_is_asked_to_apply_and_never_first() {
        let at = |episodes: u32, parents: bool, procedure: bool| pick_kind(&KcState { episodes, ..KcState::default() }, parents, procedure);
        assert!((0..24).all(|n| at(n, false, false) != Apply && at(n, true, false) != Apply));
        assert_eq!((0..6).map(|n| at(n, false, true)).collect::<Vec<_>>(), [Predict, Apply, ExplainWhy, DebugFlaw, EdgeCase, Predict]);
        // With a prerequisite to connect to, the rest of the rotation follows as it did.
        assert_eq!((0..8).map(|n| at(n, true, true)).collect::<Vec<_>>(), [Predict, Apply, ExplainWhy, DebugFlaw, EdgeCase, Connect, DevilsAdvocate, Predict]);
        // The gates for the top level still come first.
        let st = KcState { level: 4, episodes: 1, ..KcState::default() };
        assert_eq!(pick_kind(&st, false, true), DevilsAdvocate);
    }
}
