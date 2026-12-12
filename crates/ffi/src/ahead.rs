//! Questions written before they are wanted. A model takes seconds to write
//! one, and the learner should not sit through that after every answer. So a
//! question is started as soon as the engine can say what it will ask next,
//! on a thread of its own, and is picked up when the engine asks for it.

use meno_engine::controller::{Ahead, ProbePlan};
use meno_engine::llm::Llm;
use meno_engine::roles::Probe;
use meno_engine::store::Course;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// Written questions kept at once. The ones nobody came for go first.
const KEPT: usize = 24;

enum Slot {
    Writing,
    Written(Probe),
}

#[derive(Default)]
struct Slots {
    /// Goes up whenever everything here stops being wanted. A question still
    /// being written for an earlier round is dropped when it arrives.
    round: u64,
    slots: Vec<(ProbePlan, Slot)>,
}

#[derive(Default)]
pub struct Shelf {
    inner: Mutex<Slots>,
    changed: Condvar,
}

impl Shelf {
    fn lock(&self) -> MutexGuard<'_, Slots> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start writing the questions that are not here or on their way already.
    /// One that cannot be written leaves nothing behind, and is written in
    /// the ordinary way when it is asked for.
    pub fn write(self: &Arc<Self>, llm: &Arc<dyn Llm + Send + Sync>, course: &Arc<Course>, plans: Vec<ProbePlan>) {
        let mut inner = self.lock();
        for plan in plans {
            if inner.slots.iter().any(|(p, _)| p.same_question(&plan)) {
                continue;
            }
            if inner.slots.len() >= KEPT
                && let Some(oldest) = inner.slots.iter().position(|(_, s)| matches!(s, Slot::Written(_))) {
                    inner.slots.remove(oldest);
                }
            inner.slots.push((plan.clone(), Slot::Writing));
            let (shelf, llm, course, round) = (self.clone(), llm.clone(), course.clone(), inner.round);
            std::thread::spawn(move || {
                // Whatever happens, the slot must not be left saying a question is on its way.
                let written = catch_unwind(AssertUnwindSafe(|| plan.write(&*llm, &course).ok())).ok().flatten();
                let mut inner = shelf.lock();
                let mine = |(p, s): &(ProbePlan, Slot)| matches!(s, Slot::Writing) && p.same_question(&plan);
                if inner.round == round
                    && let Some(i) = inner.slots.iter().position(mine) {
                        match written {
                            Some(probe) => inner.slots[i].1 = Slot::Written(probe),
                            None => drop(inner.slots.remove(i)),
                        }
                    }
                shelf.changed.notify_all();
            });
        }
    }

    /// Forget everything, including what is still being written.
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.round += 1;
        inner.slots.clear();
        self.changed.notify_all();
    }
}

impl Ahead for Shelf {
    fn take(&self, plan: &ProbePlan) -> Option<Probe> {
        let mut inner = self.lock();
        loop {
            let i = inner.slots.iter().position(|(p, _)| p.same_question(plan))?;
            if matches!(inner.slots[i].1, Slot::Written(_)) {
                let (_, Slot::Written(probe)) = inner.slots.remove(i) else { unreachable!("checked above") };
                return Some(probe);
            }
            // Waiting for one that is under way is quicker than starting another.
            inner = self.changed.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }
}
