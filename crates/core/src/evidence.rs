//! From what the grader observed to an FSRS rating. No judgement calls are made
//! by a model here: this is a fixed function of the evidence.

use crate::memory::Rating;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Correctness {
    Correct,
    Partial,
    Incorrect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeKind {
    Predict,
    ExplainWhy,
    DebugFlaw,
    EdgeCase,
    DevilsAdvocate,
    Connect,
    /// Carry the procedure out on a concrete case. Asked of procedures only.
    Apply,
}

impl ProbeKind {
    /// The rotation every component takes. `Apply` is not in it: the
    /// scheduler adds it for a procedure.
    pub const ALL: [ProbeKind; 6] = [
        ProbeKind::Predict,
        ProbeKind::ExplainWhy,
        ProbeKind::DebugFlaw,
        ProbeKind::EdgeCase,
        ProbeKind::Connect,
        ProbeKind::DevilsAdvocate,
    ];

    /// Probes that count toward the "handles an edge case or adversarial question" gate.
    pub fn is_adversarial(self) -> bool {
        matches!(self, ProbeKind::EdgeCase | ProbeKind::DevilsAdvocate | ProbeKind::DebugFlaw)
    }
}

/// What the grader reported, after Rust has verified its quotes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub correctness: Correctness,
    /// 0 none, 1 restates, 2 gives a reason, 3 gives the mechanism.
    pub reasoning_depth: u8,
    /// Fraction of rubric points backed by a verbatim quote from the answer.
    pub completeness: f32,
    /// Index into the KC's misconception list.
    pub misconception: Option<u16>,
    pub needs_narrower_probe: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Vague,
    Wrong,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub evidence: Evidence,
    pub latency_ms: u32,
    pub answer_chars: u32,
    /// Self-reported, 1 to 5. Can lower a rating, never raise one.
    pub confidence: Option<u8>,
    /// How many options the answer was picked from, or 0 if it was written.
    /// A pick can be right by luck, and placement weighs it accordingly.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub options: u8,
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RatingCfg {
    pub pass_completeness: f32,
    /// Typing allowance subtracted from latency before judging speed.
    pub ms_per_char: u32,
    pub fast_think_ms: u32,
    pub slow_think_ms: u32,
}

impl Default for RatingCfg {
    fn default() -> Self {
        Self { pass_completeness: 0.7, ms_per_char: 250, fast_think_ms: 15_000, slow_think_ms: 120_000 }
    }
}

impl Evidence {
    pub fn verdict(&self, cfg: &RatingCfg) -> Verdict {
        if self.correctness == Correctness::Incorrect || self.misconception.is_some() {
            Verdict::Wrong
        } else if self.correctness == Correctness::Correct
            && self.completeness >= cfg.pass_completeness
            && !self.needs_narrower_probe
        {
            Verdict::Pass
        } else {
            Verdict::Vague
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub rating: Rating,
    /// The first attempt passed with no narrowing and no reveal.
    pub first_pass: bool,
    /// Narrower probes and reveals used.
    pub scaffolds: u8,
    pub misconception: Option<u16>,
}

/// Rate a finished episode. `attempts` must be non-empty.
pub fn rate(attempts: &[Attempt], told: bool, cfg: &RatingCfg) -> Outcome {
    let verdicts: Vec<Verdict> = attempts.iter().map(|a| a.evidence.verdict(cfg)).collect();
    let first = &attempts[0];
    let first_pass = verdicts[0] == Verdict::Pass;
    let any_wrong = verdicts.contains(&Verdict::Wrong);
    let final_pass = *verdicts.last().unwrap() == Verdict::Pass;
    let scaffolds = (attempts.len() - 1) as u8;
    let misconception = attempts.iter().find_map(|a| a.evidence.misconception);

    let rating = if told {
        Rating::Again
    } else if first_pass {
        let think = first.latency_ms.saturating_sub(first.answer_chars.saturating_mul(cfg.ms_per_char));
        let unsure = first.confidence.is_some_and(|c| c <= 2);
        if unsure || think >= cfg.slow_think_ms {
            Rating::Hard
        } else if first.evidence.reasoning_depth >= 3 && think <= cfg.fast_think_ms {
            Rating::Easy
        } else {
            Rating::Good
        }
    } else if verdicts[0] == Verdict::Vague && !any_wrong && final_pass {
        Rating::Hard
    } else {
        Rating::Again
    };

    Outcome { rating, first_pass: first_pass && !told, scaffolds: scaffolds + u8::from(told), misconception }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn ev(correctness: Correctness, completeness: f32) -> Evidence {
        Evidence { correctness, reasoning_depth: 2, completeness, misconception: None, needs_narrower_probe: false }
    }

    pub fn attempt(e: Evidence) -> Attempt {
        Attempt { evidence: e, latency_ms: 40_000, answer_chars: 80, confidence: None, options: 0 }
    }

    fn cfg() -> RatingCfg {
        RatingCfg::default()
    }

    #[test]
    fn vague_or_partial_is_never_a_pass() {
        assert_eq!(ev(Correctness::Partial, 1.0).verdict(&cfg()), Verdict::Vague);
        assert_eq!(ev(Correctness::Correct, 0.5).verdict(&cfg()), Verdict::Vague);
        let mut e = ev(Correctness::Correct, 1.0);
        e.needs_narrower_probe = true;
        assert_eq!(e.verdict(&cfg()), Verdict::Vague);
    }

    #[test]
    fn a_misconception_makes_a_correct_looking_answer_wrong() {
        let mut e = ev(Correctness::Correct, 1.0);
        e.misconception = Some(0);
        assert_eq!(e.verdict(&cfg()), Verdict::Wrong);
    }

    #[test]
    fn rating_table() {
        let pass = attempt(ev(Correctness::Correct, 1.0));
        let vague = attempt(ev(Correctness::Partial, 0.4));
        let wrong = attempt(ev(Correctness::Incorrect, 0.0));
        assert_eq!(rate(std::slice::from_ref(&pass), false, &cfg()).rating, Rating::Good);

        let mut deep_fast = pass.clone();
        deep_fast.evidence.reasoning_depth = 3;
        deep_fast.latency_ms = 25_000; // 80 chars of typing leaves 5 s of thinking
        assert_eq!(rate(&[deep_fast.clone()], false, &cfg()).rating, Rating::Easy);

        assert_eq!(rate(&[vague.clone(), pass.clone()], false, &cfg()).rating, Rating::Hard);
        assert_eq!(rate(&[wrong.clone(), pass.clone()], false, &cfg()).rating, Rating::Again);
        assert_eq!(rate(&[vague.clone(), wrong.clone(), pass.clone()], false, &cfg()).rating, Rating::Again);
        assert_eq!(rate(&[vague.clone(), vague.clone(), vague.clone()], false, &cfg()).rating, Rating::Again);
        // Passing a retest after being shown the answer is still a lapse.
        assert_eq!(rate(&[wrong, pass.clone()], true, &cfg()).rating, Rating::Again);
        assert!(!rate(&[vague, pass], true, &cfg()).first_pass);
    }

    #[test]
    fn a_written_answer_is_stored_as_it_always_was_and_a_pick_says_how_many_it_was_from() {
        let written = attempt(ev(Correctness::Correct, 1.0));
        let json = serde_json::to_string(&written).unwrap();
        assert!(!json.contains("options"), "{json}");
        assert_eq!(serde_json::from_str::<Attempt>(&json).unwrap(), written);
        let picked = Attempt { options: 4, ..written };
        assert_eq!(serde_json::from_str::<Attempt>(&serde_json::to_string(&picked).unwrap()).unwrap(), picked);
    }

    #[test]
    fn confidence_and_slowness_only_lower_a_rating() {
        let mut a = attempt(ev(Correctness::Correct, 1.0));
        a.evidence.reasoning_depth = 3;
        a.latency_ms = 21_000;
        a.confidence = Some(5);
        assert_eq!(rate(&[a.clone()], false, &cfg()).rating, Rating::Easy);
        a.confidence = Some(2);
        assert_eq!(rate(&[a.clone()], false, &cfg()).rating, Rating::Hard);
        a.confidence = Some(5);
        a.latency_ms = 200_000;
        assert_eq!(rate(&[a.clone()], false, &cfg()).rating, Rating::Hard);
        // High confidence cannot rescue a wrong answer.
        let mut w = attempt(ev(Correctness::Incorrect, 0.0));
        w.confidence = Some(5);
        assert_eq!(rate(&[w], false, &cfg()).rating, Rating::Again);
    }
}
