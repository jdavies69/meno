//! The deterministic core of elenchus: no I/O, no clock, no LLM.

// Several parallel arrays are indexed by KC; an index reads better than a zip.
#![allow(clippy::needless_range_loop)]

pub mod diagnostic;
pub mod evidence;
pub mod fit;
pub mod graph;
pub mod memory;
pub mod metrics;
pub mod rng;
pub mod schedule;
pub mod state;

pub use evidence::{Attempt, Correctness, Evidence, ProbeKind};
pub use graph::{Edge, Kc, KcGraph};
pub use memory::{Mem, MemoryModel, Rating, Ts};
pub use schedule::Action;
pub use state::{Engine, EngineCfg, Event, EventKind, KcState, Purpose, ReviewRecord, State};
pub mod sim;
