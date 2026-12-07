//! Synthetic learners and courses, for testing the engine without an LLM.
//!
//! The learner here is ground truth that the engine cannot see. It forgets
//! exponentially, whereas the engine assumes FSRS-7, so the engine is being
//! tested against a model it does not share.

pub mod course;
pub mod harness;
pub mod learner;

pub use course::layered;
pub use harness::{RunResult, StudyCfg, run_blocked, run_engine};
pub use learner::{Ctx, Learner, LearnerCfg};
