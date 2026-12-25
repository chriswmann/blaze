//! The value stack's one push/pop seam (docs: port27/tempo-run/UNWIND.md, 3.5, piece P5): beside
//! each waiting value, `val_tys` keeps what the walk OWNS of it that needs drop ([`Owns`]), so a
//! call that may unwind while an operand waits can drop that operand on its cleanup path.
//!
//! The rule, from the Reference, "Destructors" (temporaries): "Temporaries are also created to
//! hold the result of operands to an expression while the other operands are evaluated. The
//! temporaries are associated to the scope of the expression with that operand. Since the
//! temporaries are moved from once the expression is evaluated, dropping them has no effect
//! unless one of the operands to an expression breaks out of the expression, returns, or panics."
//! Its example: in `(PrintOnDrop("first operand"), PrintOnDrop("second operand"), loop { break; })`
//! "the first two operands are dropped in reverse order", so the waiting operands drop top of the
//! stack first.
//!
//! What is [`Owns::Whole`]`(g)`: an operand the walk holds in a place of its own, by value, whose type `g`
//! needs drop: the caller's copy of an aggregate argument (`Task::ArgCopy`: every argument of a
//! call, method call, closure call or overloaded operator, and an assignment's right side read
//! late). A value moved into a call is popped with the call's arguments before the call is made,
//! so it is never both waiting and passed. What is [`Owns::Nothing`]: a scalar (no type that needs drop is
//! held as one: `Repr` holds those as aggregates), a reference, an unsized place (only ever
//! borrowed), a place of a binding or a static (owned by its binding's scope, which `drop_from`
//! drops), a temporary held by its statement's scope (`hold_temp`: dropped by that scope).
//!
//! An aggregate literal being built ([`Owns::Parts`]): its place waits under each part's
//! expression, and is owned part by part. `S { a: String::new(), b: f() }`: while `f()` runs,
//! `a` is stored and `b` not yet; dropping the whole literal would drop `b`'s uninitialized
//! bytes, dropping nothing would skip `a`'s destructor. So each part stored that needs drop is
//! recorded (`Task::InitAt`: [`Walk::stored_part`]) and a cleanup drops exactly those, the last
//! stored first: the Reference, "Destructors" (temporaries), whose rule is MIR's too: an
//! aggregate's operands are temporaries until the aggregate is made, dropped in reverse order of
//! creation when a later operand panics. Once every part is stored (`Task::LitBuilt`:
//! [`Walk::literal_built`]) the literal is one value, owned whole ([`Owns::Whole`] of its type
//! when that needs drop: its own `Drop` impl runs from then on). Literals nest (a part may be a
//! literal itself), and the inner one is built while the outer waits, so the recorded parts are
//! one LIFO list, `lit_parts`, each literal's from its `from` up to the next literal's.
//!
//! An early exit (`return`, `?`, `break`, `continue`) drops the values waiting inside what it
//! leaves, as an unwind drops them all: both take them from [`Walk::next_owed`], among the
//! drop scopes' entries by the scopes each value stands in.
//!
//! What is refused ([`BuildError::NoCleanup`] when a call that may unwind, or an exit, meets it): an owned
//! waiting value whose type has no layout row, and one not held in memory (drop glue takes its
//! address).

use core::alloc::Allocator;

use blaze_own::Vec;
use blaze_typeck::PTy;

use super::unwind_ladder::DropStep;
use super::{Held, Repr, V, Walk, malformed};
use crate::BuildError;

/// What the walk owns of a value waiting on the stack, beside it in `Walk::val_tys`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Owns {
    /// Nothing that needs drop (see the module's list).
    Nothing,
    /// The whole value, of this ground type, which needs drop.
    Whole(PTy),
    /// An aggregate literal being built: its parts stored so far that need drop are
    /// `Walk::lit_parts[from..]`, up to the next literal's `from` above it.
    Parts { from: u32 },
}

/// A point in what the frame holds: so many drop-scope entries (`scope_pats`) and so many
/// waiting values (`vals`), counted from the outermost.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct Level {
    pub(super) held: usize,
    pub(super) vals: usize,
}

/// Where a walk of what the frame owes stands ([`Walk::next_owed`]).
#[derive(Clone, Copy, Default)]
pub(super) struct OwedAt {
    held: usize,
    val: usize,
    /// How much of value `val` was given: a literal's parts one by one.
    part: usize,
}

/// One thing a frame owes a drop.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OwedDrop {
    /// A drop-scope entry.
    Held(Held),
    /// A waiting value, or a stored part of a literal being built, of ground type `g`.
    Value { g: PTy, at: (blaze_lir::Value, i32) },
}

impl OwedDrop {
    pub(super) fn step(self) -> DropStep {
        match self {
            Self::Held(held) => DropStep::Held(held),
            Self::Value { g, at } => DropStep::Field { g, at },
        }
    }
}

/// The refusal for an owned waiting value whose type the walk has no layout row of.
const NOT_GROUNDED: BuildError = BuildError::NoCleanup {
    what: "an owned operand evaluated before this call waits on the value stack and its type has no layout row, so the unwind path cannot drop it exactly",
};

impl<A: Allocator + Copy> Walk<'_, '_, '_, A> {
    /// Pushes `v`; `ty` is `Some(g)` only for a value the walk owns whose ground type `g` needs
    /// drop, else `None`.
    pub(super) fn push_val(&mut self, v: V, ty: Option<PTy>) {
        self.push_owned(v, ty.map_or(Owns::Nothing, Owns::Whole));
    }

    /// Pushes the place of an aggregate literal about to be built: owned part by part
    /// ([`Owns::Parts`]), none stored yet.
    pub(super) fn push_literal(&mut self, at: (blaze_lir::Value, i32)) {
        let from = self.lit_parts.len() as u32;
        self.push_owned(V::Place(at.0, at.1), Owns::Parts { from });
    }

    fn push_owned(&mut self, v: V, owns: Owns) {
        self.vals.push(v);
        self.val_tys.push(owns);
        self.val_scopes.push((self.temp_marks.len() as u32, self.scope_marks.len() as u32));
        self.note_push();
        debug_assert_eq!(self.vals.len(), self.val_tys.len(), "the value stack and its types out of step");
    }

    /// Pops the top value and what is owned of it. An empty stack gives `V::None`: the callers
    /// that pop unchecked are the ones that discard what they pop (as they discarded
    /// `Vec::pop`'s `None`); a pop whose value is used goes through `Walk::pop`, which refuses
    /// an empty stack by name first.
    pub(super) fn pop_val(&mut self) -> V {
        let len = self.vals.len().saturating_sub(1);
        self.forget_parts(len);
        self.val_tys.pop();
        self.val_scopes.pop();
        let v = self.vals.pop().unwrap_or(V::None);
        self.note_stack(self.vals.len(), None);
        debug_assert_eq!(self.vals.len(), self.val_tys.len(), "the value stack and its types out of step");
        v
    }

    /// Drops the values from `len` on (a call's arguments, taken).
    pub(super) fn truncate_vals(&mut self, len: usize) {
        self.forget_parts(len);
        self.vals.truncate(len);
        self.val_tys.truncate(len);
        self.val_scopes.truncate(len);
        self.note_stack(self.vals.len(), None);
        debug_assert_eq!(self.vals.len(), self.val_tys.len(), "the value stack and its types out of step");
    }

    /// Removes the value at `at` (a callee pointer under its arguments), what is owned of it
    /// with it: a literal's recorded parts leave `lit_parts`, and the literals above it start
    /// that many rows lower.
    pub(super) fn remove_val(&mut self, at: usize) -> V {
        if let Some(&Owns::Parts { from }) = self.val_tys.get(at) {
            let end = self.parts_end(at);
            let len = self.lit_parts.len();
            self.lit_parts.copy_within(end..len, from as usize);
            let gone = (end - from as usize) as u32;
            self.lit_parts.truncate(len - gone as usize);
            for o in self.val_tys[at + 1..].iter_mut() {
                if let Owns::Parts { from } = o {
                    *from -= gone;
                }
            }
        }
        self.val_tys.remove(at);
        self.val_scopes.remove(at);
        let v = self.vals.remove(at);
        self.note_stack(self.vals.len(), Some(at));
        debug_assert_eq!(self.vals.len(), self.val_tys.len(), "the value stack and its types out of step");
        v
    }

    /// The recorded parts of the values from `len` on leave with them: `lit_parts` is cut back
    /// to the lowest of their literals' `from`.
    fn forget_parts(&mut self, len: usize) {
        let lowest = self.val_tys.get(len..).and_then(|gone| {
            gone.iter().find_map(|o| match *o {
                Owns::Parts { from } => Some(from as usize),
                _ => None,
            })
        });
        if let Some(from) = lowest {
            self.lit_parts.truncate(from);
        }
    }

    /// Where the parts of the literal at stack row `i` end in `lit_parts`: the next literal's
    /// `from` above it, else the list's end.
    fn parts_end(&self, i: usize) -> usize {
        self.val_tys[i + 1..]
            .iter()
            .find_map(|o| match *o {
                Owns::Parts { from } => Some(from as usize),
                _ => None,
            })
            .unwrap_or(self.lit_parts.len())
    }

    /// `Task::InitAt` stored a part held as `repr` at `off` into the literal on top: owned by
    /// the literal from now on when its type needs drop.
    pub(super) fn stored_part(&mut self, off: u32, repr: Repr) -> Result<(), BuildError> {
        let Repr::Agg(l) = repr else { return Ok(()) };
        if !self.layouts[l as usize].needs_drop {
            return Ok(());
        }
        let Some(Owns::Parts { .. }) = self.val_tys.last() else {
            return Err(malformed("a part stored into a place that is not an aggregate literal being built"));
        };
        let g = self.layouts[l as usize].ty;
        self.lit_parts.push((off, g));
        Ok(())
    }

    /// `Task::LitBuilt`: every part of the literal on top (laid out as row `l`) is stored, so
    /// it is one value, owned whole when its type needs drop; its recorded parts go.
    pub(super) fn literal_built(&mut self, l: u32) -> Result<(), BuildError> {
        let Some(&Owns::Parts { from }) = self.val_tys.last() else {
            return Err(malformed("an aggregate literal finished whose place is not on top of the value stack"));
        };
        self.lit_parts.truncate(from as usize);
        let layout = &self.layouts[l as usize];
        let whole = if layout.needs_drop { Owns::Whole(layout.ty) } else { Owns::Nothing };
        if let Some(top) = self.val_tys.last_mut() {
            *top = whole;
        }
        Ok(())
    }

    /// The type row of the caller's copy of an argument held as `repr`: its ground type when it
    /// needs drop (the copy is the walk's own until the call takes it), else `None`.
    pub(super) fn owned_arg(&self, repr: Repr) -> Option<PTy> {
        match repr {
            Repr::Agg(l) if self.layouts[l as usize].needs_drop => Some(self.layouts[l as usize].ty),
            _ => None,
        }
    }

    /// Whether a value waiting on the stack must be dropped if a call made now unwinds: an
    /// owned whole value whose type needs drop, or a literal with a part stored that does.
    /// Refuses what [`Self::next_owed`] refuses.
    pub(super) fn waiting_owned(&self) -> Result<bool, BuildError> {
        let held = self.scope_pats.len();
        let mut at = OwedAt { held, ..OwedAt::default() };
        Ok(self.next_owed(&mut at, Level { held, vals: self.vals.len() })?.is_some())
    }

    /// Everything open now: every drop-scope entry and every waiting value.
    pub(super) fn level(&self) -> Level {
        Level { held: self.scope_pats.len(), vals: self.vals.len() }
    }

    /// The next thing the frame owes from `at` on, below `to`, first made first; a frame's drops
    /// run in the reverse of this order.
    ///
    /// A waiting value belongs to its expression, which stands inside the drop and temporary
    /// scopes open when it was pushed: it comes after every entry of those (one a later operand
    /// adds too), and before the entries of any scope opened since. rustc's MIR has the same:
    /// each expression is a scope, and an operand is dropped by the scope of its expression.
    ///
    /// Refuses by name an owned value whose type has no layout row, and one that is not held in
    /// memory (drop glue takes its address).
    pub(super) fn next_owed(&self, at: &mut OwedAt, to: Level) -> Result<Option<OwedDrop>, BuildError> {
        while at.val < to.vals {
            let i = at.val;
            let (Some(&owns), Some(&(temps, depth))) = (self.val_tys.get(i), self.val_scopes.get(i)) else {
                return Err(malformed("a waiting value past the value stack"));
            };
            let opened = [self.temp_marks.get(temps as usize), self.scope_marks.get(depth as usize)];
            let inside = opened.into_iter().flatten().map(|&m| m as usize).fold(to.held, usize::min);
            if at.held < inside {
                at.held += 1;
                return Ok(self.scope_pats.get(at.held - 1).copied().map(OwedDrop::Held));
            }
            let part = match owns {
                Owns::Nothing => None,
                Owns::Whole(g) => {
                    let Some(l) = self.find_layout(g) else { return Err(NOT_GROUNDED) };
                    (self.layouts[l as usize].needs_drop && at.part == 0).then_some((0, g))
                }
                Owns::Parts { from } => {
                    let k = from as usize + at.part;
                    if k < self.parts_end(i) { self.lit_parts.get(k).copied() } else { None }
                }
            };
            let Some((off, g)) = part else {
                at.val += 1;
                at.part = 0;
                continue;
            };
            at.part += 1;
            let V::Place(p, base) = self.vals[i] else {
                return Err(BuildError::NoCleanup {
                    what: "an owned operand whose type needs drop waits on the value stack not as a place, so its drop glue has no address to take",
                });
            };
            let off = i32::try_from(off).map_err(|_| malformed("a literal's part past an `i32` offset"))?;
            return Ok(Some(OwedDrop::Value { g, at: (p, base + off) }));
        }
        if at.held < to.held {
            at.held += 1;
            return Ok(self.scope_pats.get(at.held - 1).copied().map(OwedDrop::Held));
        }
        Ok(None)
    }

    /// What the frame owes between `from` and `to`, as steps in drop order: last made first.
    pub(super) fn owed_steps(&self, from: Level, to: Level) -> Result<Vec<DropStep, A>, BuildError> {
        let mut steps = Vec::new_in(self.alloc);
        let mut at = OwedAt { held: from.held, val: from.vals, part: 0 };
        while let Some(owed) = self.next_owed(&mut at, to)? {
            steps.push(owed.step());
        }
        steps.reverse();
        Ok(steps)
    }
}
