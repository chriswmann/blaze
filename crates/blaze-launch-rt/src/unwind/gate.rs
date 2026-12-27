//! The gate every call into the system unwinder's registry passes, closed once as the process
//! ends.
//!
//! libgcc's destructor frees its registry (a b-tree of the registered entries) while the process
//! exits, and other threads may still be making first calls then: a program whose `main` returned
//! with a detached thread at work. A registration that runs across that destructor writes into
//! freed nodes and breaks the heap. So the gate is closed before any library's destructor, and
//! closing waits for the calls inside it.
//!
//! One word: [`CLOSED`], and below it how many threads are at the gate. A thread counts itself
//! first and then looks at the bit, so the closer, which sets the bit first and then looks at the
//! count, sees every thread that saw it open. All of it is `AcqRel`: what a caller did inside is
//! before the closer's return.

#[cfg(blaze_check)]
use blaze_check::sync::atomic::{AtomicU32, Ordering};
#[cfg(not(blaze_check))]
use core::sync::atomic::{AtomicU32, Ordering};

const CLOSED: u32 = 1 << 31;

/// A planted bug for the gate's interleaving control. `pub(crate)`: only the test chooses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Plant {
    None,
    /// The bit is looked at before the thread counts itself: the closer can miss it.
    LookThenCount,
}

pub struct Gate {
    word: AtomicU32,
}

impl Default for Gate {
    fn default() -> Gate {
        Gate::new()
    }
}

impl Gate {
    pub const fn new() -> Gate {
        Gate { word: AtomicU32::new(0) }
    }

    /// Runs `call` unless the gate is closed; whether it ran. No [`close`](Gate::close) returns
    /// while it runs.
    pub fn pass(&self, call: impl FnOnce()) -> bool {
        self.pass_with(Plant::None, call)
    }

    pub(crate) fn pass_with(&self, plant: Plant, call: impl FnOnce()) -> bool {
        let open = match plant {
            Plant::None => self.word.fetch_add(1, Ordering::AcqRel) & CLOSED == 0,
            Plant::LookThenCount => {
                let seen = self.word.load(Ordering::Acquire);
                self.word.fetch_add(1, Ordering::AcqRel);
                seen & CLOSED == 0
            }
        };
        if open {
            call();
        }
        self.word.fetch_sub(1, Ordering::AcqRel);
        open
    }

    /// Closes the gate for good, then calls `pause` between looks until no thread is inside it;
    /// `false` when `looks` of them found one still there.
    pub fn close(&self, looks: u32, mut pause: impl FnMut()) -> bool {
        let mut word = self.word.fetch_or(CLOSED, Ordering::AcqRel);
        for _ in 0..looks {
            if word & !CLOSED == 0 {
                return true;
            }
            pause();
            word = self.word.load(Ordering::Acquire);
        }
        word & !CLOSED == 0
    }
}

#[cfg(all(test, not(blaze_check)))]
mod tests {
    use super::Gate;

    /// Open it runs the call; closed it does not; a close with a call inside gives up after its
    /// looks and says so.
    #[test]
    fn a_closed_gate_runs_nothing() {
        let gate = Gate::new();
        let mut ran = 0;
        assert!(gate.pass(|| ran += 1));
        assert!(gate.pass(|| assert!(!gate.close(3, || ()))));
        assert!(!gate.pass(|| ran += 1));
        assert!(gate.close(3, || ()));
        assert_eq!(ran, 1);
    }
}

/// `RUSTFLAGS="--cfg blaze_check" cargo test -p blaze-launch-rt --release model_gate`.
#[cfg(all(test, blaze_check))]
mod model_gate {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::Arc;

    use blaze_check::{cell::UnsafeCell, thread};

    use super::{Gate, Plant};

    /// The registry the destructor frees: whether it is live, and how many entries it took. Every
    /// touch of it is checked by the model for a data race too.
    struct Registry(UnsafeCell<(bool, u32)>);
    // SAFETY: the gate is what keeps its uses apart; the model reports any that meet.
    unsafe impl Sync for Registry {}
    // SAFETY: as above.
    unsafe impl Send for Registry {}

    /// Two callers against one closer that then frees the registry, under every interleaving.
    /// How many executions ran, or the model's finding.
    fn explore(plant: Plant) -> Result<u64, String> {
        let runs = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&runs);
        std::panic::catch_unwind(move || {
            blaze_check::model(move || {
                count.fetch_add(1, Relaxed);
                let shared = Arc::new((Gate::new(), Registry(UnsafeCell::new((true, 0)))));
                let callers: Vec<_> = (0..2)
                    .map(|_| {
                        let shared = Arc::clone(&shared);
                        thread::spawn(move || {
                            shared.0.pass_with(plant, || {
                                // SAFETY: a read, which the model checks against the closer's write.
                                shared.1.0.with(|it| unsafe { assert!((*it).0, "an entry put in a freed registry") });
                            });
                        })
                    })
                    .collect();
                if shared.0.close(64, thread::yield_now) {
                    // SAFETY: the gate is closed and empty; the model checks that no read meets it.
                    shared.1.0.with_mut(|it| unsafe { (*it).0 = false });
                }
                for caller in callers {
                    caller.join().expect("a caller");
                }
            });
        })
        .map(|()| runs.load(Relaxed))
        .map_err(|why| why.downcast_ref::<String>().cloned().unwrap_or_else(|| "a finding".to_owned()))
    }

    #[test]
    fn model_gate_no_call_meets_the_destructor() {
        let runs = explore(Plant::None).expect("no finding");
        assert!(runs > 10, "the model ran {runs} executions");
    }

    #[test]
    fn model_gate_catches_the_planted_look_before_the_count() {
        let why = explore(Plant::LookThenCount).expect_err("the planted bug is found");
        println!("found: {why}");
    }
}
