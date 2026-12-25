//! What landing blocks share: the drops a frame owes when a call unwinds, as one chain of
//! blocks per walk instead of one copy per landing.
//!
//! A function with n calls and n values to drop has n landings owing up to n drops each; an
//! early exit's ladder (walk/unwind_ladder.rs) has a landing per value dropped, each owing the
//! rest. Written out at each landing that is n^3 drops for n `?` over a struct of n parts:
//! x11rb's `atom_manager!` (90 cookies) was 1,053,404 instructions, and its walk outgrew a
//! task's frame. rustc's drop tree (`rustc_mir_build::builder::scope::DropTree`) shares them the
//! same way: "Drops are stored in a tree, with each node's parent the next drop to do".
//!
//! A LINK is a block of one parameter, the exception, that performs one owed drop as cleanup
//! code (`self.cleanup` set: plain calls, state left as it was) and goes on to the link under it
//! with the exception, or `resume`s when there is none. A landing does what is its own, then
//! goes to the first link of what it shares.
//!
//! - **The frame's chain** ([`Walk::frame_link`]): one [`Rung`] per drop-scope entry and per
//!   waiting operand (walk/val_stack.rs `next_owed`), outermost at the bottom. A rung is good while its entry is still at that place with the state its
//!   drop was written for ([`EntryState`]: what `drop_held` reads that is not in memory) and
//!   every rung under it is good; from the first that is not, the rungs are written anew.
//! - **A ladder's links** (`owed`'s second part): `owed[i]`'s link performs `owed[i]`, then
//!   what is under it on the stack, which nothing changes while it is there.
//!
//! Why a link's operands are defined wherever a landing goes to it: an entry's address is made
//! before the entry joins its scope, and a step's before its sequence starts; every landing that
//! owes it is after that, so the definition dominates them all, and so what they share.
//!
//! In a coroutine's body the frame's chain is not kept from one landing to the next: two calls
//! may have a suspension between them, and the split (blaze-lir coroutine_unwind.rs) keeps a
//! value direct in a landing only on one side of every suspension.

use core::alloc::Allocator;

use blaze_lir::{Block, Ty};

use super::unwind_ladder::DropStep;
use super::val_stack::{Level, OwedAt, OwedDrop};
use super::{Held, Home, LocalOwn, Walk, malformed};
use crate::BuildError;

/// Where a landing goes on: a link, or `None`, nothing shared left to drop.
pub(super) type Link = Option<Block>;

/// What `drop_held` of an entry reads of the walk's state.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EntryState {
    /// Nothing but the entry; a waiting value.
    Fixed,
    /// A binding: who owns it, where it is, its static state, the parts moved out so far.
    Local { own: LocalOwn, home: Option<Home>, init: bool, uninit: bool, parts: usize },
    /// An environment's field: its static state.
    Env { pending: bool },
    /// A value by its moves word: the parts moved out so far.
    Parts(usize),
}

/// One entry's or waiting value's place in the frame's chain.
#[derive(Clone, Copy)]
pub(super) struct Rung {
    owed: OwedDrop,
    state: EntryState,
    /// Where a landing owing this entry and every one under it goes on.
    link: Link,
}

impl<A: Allocator + Copy> Walk<'_, '_, '_, A> {
    fn entry_state(&self, owed: OwedDrop) -> EntryState {
        let OwedDrop::Held(h) = owed else { return EntryState::Fixed };
        match h {
            Held::Rest { .. } | Held::Temp { .. } => EntryState::Fixed,
            Held::Moved { mask, .. } => EntryState::Parts(self.parts_moved(mask)),
            Held::EnvPlace(j) => EntryState::Env { pending: self.env_place_pending(j) },
            Held::Pat(p) => {
                let own = self.owned.get(p.ix()).copied().unwrap_or(LocalOwn::None);
                let rest = own.as_drop().and_then(|o| o.rest);
                EntryState::Local {
                    own,
                    home: self.slots.get(p.ix()).copied().flatten().map(|(home, _)| home),
                    init: self.init.get(p.ix()).copied().unwrap_or(false),
                    uninit: self.definitely_uninit.get(p.ix()).copied().unwrap_or(false),
                    parts: rest.map_or(0, |mask| self.parts_moved(mask)),
                }
            }
        }
    }

    /// The link of all the frame owes under `below`. The builder's current block must have its
    /// terminator and be live; the caller begins its own next.
    pub(super) fn frame_link(&mut self, below: Level) -> Result<Link, BuildError> {
        let top = self.level();
        if below.held > top.held || below.vals > top.vals {
            return Err(malformed("a frame's owed drops past the open drop scopes"));
        }
        if self.co.is_some() {
            self.rungs.clear();
        }
        let mut at = OwedAt::default();
        let mut link = None;
        let mut n = 0;
        while let Some(owed) = self.next_owed(&mut at, below)? {
            let state = self.entry_state(owed);
            match self.rungs.get(n) {
                Some(rung) if rung.owed == owed && rung.state == state => link = rung.link,
                _ => {
                    self.rungs.truncate(n);
                    let owes = match owed {
                        OwedDrop::Held(held) => self.held_pending(held),
                        OwedDrop::Value { .. } => true,
                    };
                    if owes {
                        link = Some(self.write_link(owed.step(), link)?);
                    }
                    self.rungs.push(Rung { owed, state, link });
                }
            }
            n += 1;
        }
        Ok(link)
    }

    /// The link of what a ladder's landing made now owes: [`Self::owed`], top first. The
    /// builder's current block as for [`Self::frame_link`].
    pub(super) fn owed_link(&mut self) -> Result<Link, BuildError> {
        let made = self.owed.iter().rposition(|(_, link)| link.is_some()).map_or(0, |i| i + 1);
        let mut under = made.checked_sub(1).and_then(|i| self.owed.get(i)).and_then(|(_, link)| *link).flatten();
        for i in made..self.owed.len() {
            let step = self.owed[i].0;
            under = match step {
                // The bottom of a scope exit's ladder: the frame's chain. Not at the bottom, what
                // is under it is not the chain's end.
                DropStep::Frame { below } if i == 0 => self.frame_link(below)?,
                step if self.step_owes(step)? => Some(self.write_link(step, under)?),
                _ => under,
            };
            self.owed[i].1 = Some(under);
        }
        Ok(under)
    }

    /// Ends a landing's own part: on to `link` with `exception`, or `resume`.
    pub(super) fn go_on(&mut self, link: Link, exception: blaze_lir::Value) {
        match link {
            Some(block) => self.jump(block, &[exception]),
            None => {
                self.b.resume(exception);
            }
        }
    }

    /// The link that performs `step`, then goes on to `under`.
    fn write_link(&mut self, step: DropStep, under: Link) -> Result<Block, BuildError> {
        let link = self.create();
        self.reach(link);
        self.begin(link);
        let exception = self.b.param(Ty::PTR);
        self.cleanup = true;
        let done = self.perform(step, false);
        self.cleanup = false;
        done?;
        self.go_on(under, exception);
        Ok(link)
    }
}
