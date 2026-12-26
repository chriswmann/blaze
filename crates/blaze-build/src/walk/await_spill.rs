//! What an `.await` keeps of the values waiting on the walk's stack (ASYNC.md P8; main's
//! rulings of 2026-11-16, async-P8-4: the flow layer is the one owner of what crosses a
//! suspension; the walk never invents a slot that lives across one).
//!
//! An operand evaluated before an `.await` in the same expression (`f(&guard(), x.await)`,
//! `a + x.await`) is a program temporary: the flow layer names it as a local of its own (the
//! Reference, "Temporary scopes": operands are held in temporaries while the others are
//! evaluated) and saves it when it is live across the suspension. The walk holds it as a value
//! on its stack; before the loop it LOOKS UP that local in the flow's table by the value's
//! expression (walk/state_names.rs `waiting_local`), WRITES the value to a slot named as that
//! local (placed at the local's offset in the state by the split), and on the Ready edge READS
//! it back. A waiting value the flow saves no local for is read by nothing after the `.await`
//! (every path from it leaves the expression); the split refuses one that is.
//!
//! A value made again after a resume is never written (blaze-lir coroutine.rs `REMADE`: a
//! slot's address, a constant, a function's or data's address): a place operand whose pointer
//! is a slot's address keeps its bytes in that slot, which is the local's own (named where the
//! walk made it) or refused by the split when unnamed and read after the suspension.

//!
//! An `.await` under a branch (`(x.await, if c { y.await } else { 0 })`) suspends on one path to the
//! join and not on another, so a value read back after it is one path's alone. The values waiting
//! under a branching expression are therefore written once before it and read back once at its
//! end; the `.await`s inside leave them alone ([`Walk::keep_waiting`]). Nothing inside reads
//! them: what an exit drops of the stack is in memory (val_stack.rs: no scalar needs drop).

use core::alloc::Allocator;

use blaze_lir::builder::MemAttrs;
use blaze_lir::func::{SlotId, SlotKind};
use blaze_lir::{Flags, Op, Ty, Value};
use blaze_own::Vec;
use blaze_typeck::{CtorKind, Def, Expr, ExprId, ItemKey, Lit, PNode};

use super::val_stack::Owns;
use super::{PTR_BITS, Repr, V, Walk, malformed};
use crate::BuildError;

/// One waiting value preserved across a suspend: a runtime value spilled into the flow's saved
/// slot, a pure compile-time constant aggregate (`At::Const` in `blaze-flow-lower`, so it has no
/// flow local) re-materialized on the Ready edge, or a scalar loaded directly from a saved state
/// slot or upvar (`blaze-flow-lower` `settle_operand` skips creating a separate temporary for
/// reference-bearing places, keeping the value in its binding or upvar) reloaded on the Ready edge.
#[derive(Clone, Copy)]
pub(super) enum Spilled {
    Slot { at: usize, slot: SlotId, ty: Ty, form: Form },
    Remat { at: usize, kind: RematConst },
    Reload { at: usize, base: ReloadBase, off: i32, ty: Ty, align: u8, form: Form },
}

#[derive(Clone, Copy)]
pub(super) enum ReloadBase {
    Slot(SlotId),
    State(Value),
}

#[derive(Clone, Copy)]
pub(super) enum RematConst {
    UnitAdt { layout: u32, variant: u32 },
    Const { expr: ExprId, item: ItemKey },
    ConstBlock { expr: ExprId },
    StrLit { expr: ExprId },
    CStrLit { expr: ExprId },
}

#[derive(Clone, Copy)]
enum Form {
    Scalar,
    Place(i32),
    Unsized(i32),
}

/// The waiting values a branching expression keeps in their saved locals while it is built.
pub(super) struct Kept<A: Allocator> {
    spilled: Vec<Spilled, A>,
    /// The values below this height of the stack are kept.
    below: usize,
}

impl<A: Allocator + Copy> Walk<'_, '_, '_, A> {
    /// `scan_flags`, once every expression has its parent: marks each expression that branches (a
    /// path through it may skip a part of it) and holds an `.await` of this body. One step an
    /// expression: a walk up ends where an earlier one went.
    pub(super) fn mark_branching_awaits(&mut self) -> Result<(), BuildError> {
        let body = self.body;
        if !body.exprs.iter().any(|x| matches!(x, Expr::Await(_))) {
            return Ok(());
        }
        let mut seen: Vec<bool, A> = Vec::with_capacity_in(body.exprs.len(), self.alloc);
        seen.resize(body.exprs.len(), false);
        self.branching_await.clear();
        self.branching_await.resize(body.exprs.len(), false);
        for (i, x) in body.exprs.iter().enumerate() {
            if !matches!(x, Expr::Await(_)) {
                continue;
            }
            let mut at = i;
            while let Some(&(up, _)) = self.expr_parent.get(at)
                && let Ok(up) = usize::try_from(up)
                && let Some(&parent) = body.exprs.get(up)
                && let Some(been) = seen.get_mut(up)
                && !*been
            {
                *been = true;
                let branches = match parent {
                    // Another body's `.await`.
                    Expr::Closure { .. } | Expr::AsyncBlock { .. } => break,
                    Expr::If { .. } | Expr::Match { .. } | Expr::Loop { .. } => true,
                    Expr::Binary { op, .. } => matches!(op, blaze_typeck::BinOp::And | blaze_typeck::BinOp::Or),
                    Expr::Block { stmts, .. } => {
                        let list = body.stmt_lists.get(stmts.range()).ok_or(malformed("a block's statements past `stmt_lists`"))?;
                        self.break_target.get(up) == Some(&true)
                            || list.iter().any(|s| matches!(body.stmts.get(s.ix()), Some(blaze_typeck::Stmt::Let { else_: Some(_), .. })))
                    }
                    _ => false,
                };
                if let Some(mark) = self.branching_await.get_mut(up) {
                    *mark = branches;
                }
                at = up;
            }
        }
        Ok(())
    }

    /// Before branching expression `e` with an `.await` inside is built: the values waiting are
    /// written to their saved locals, for [`Walk::waiting_kept`] to read back at its end.
    pub(super) fn keep_waiting(&mut self, e: ExprId) -> Result<(), BuildError> {
        let below = self.vals.len();
        if self.names.is_none() || !self.live || below == self.kept_below() || self.branching_await.get(e.ix()) != Some(&true) {
            return Ok(());
        }
        let spilled = self.spill_waiting(e)?;
        self.kept.push(Kept { spilled, below });
        self.work.push(super::Task::WaitingKept(e));
        Ok(())
    }

    /// The branching expression [`Walk::keep_waiting`] wrote for is built, its value on top.
    pub(super) fn waiting_kept(&mut self) -> Result<(), BuildError> {
        let kept = self.kept.pop().ok_or(malformed("waiting values read back that no branching expression kept"))?;
        if self.live {
            self.reload_waiting(&kept.spilled)?;
        }
        Ok(())
    }

    /// The height of the stack below which every waiting value is kept by a branching expression.
    fn kept_below(&self) -> usize {
        self.kept.last().map_or(0, |k| k.below)
    }

    /// Whether `x` is made again after a resume (blaze-lir coroutine.rs `can_remat`).
    fn remade(&self, x: Value) -> bool {
        const MAX_DEPTH: u8 = 16;
        const MAX_NODES: usize = 64;
        let view = self.b.func().view();
        let mut stack = [(0usize, 0u8); MAX_NODES];
        let Some(first) = stack.get_mut(0) else { return false };
        *first = (x.index(), MAX_DEPTH);
        let mut len = 1usize;
        let mut visited = 0usize;
        while len > 0 {
            len -= 1;
            let Some(&(v, depth)) = stack.get(len) else { return false };
            if v >= view.len() {
                return false;
            }
            // Entry parameter 1 is the coroutine's `state` pointer (available in every poll & drop).
            if v == 1 && view.op(v) == Op::Param {
                continue;
            }
            visited += 1;
            if depth == 0 || visited > MAX_NODES {
                return false;
            }
            match view.op(v) {
                Op::SlotAddr
                | Op::Iconst
                | Op::IconstWide
                | Op::Fconst
                | Op::FconstWide
                | Op::Vconst
                | Op::Null
                | Op::Uninit
                | Op::FuncAddr
                | Op::DataAddr => {}
                Op::PtrAdd
                | Op::PtrAddr
                | Op::Expose
                | Op::FromExposed
                | Op::PtrWithAddr
                | Op::Zext
                | Op::Sext
                | Op::Trunc
                | Op::Bitcast
                | Op::Fpext
                | Op::Fptrunc
                | Op::UitoFp
                | Op::SitoFp
                | Op::Add
                | Op::Sub
                | Op::Mul
                | Op::Neg
                | Op::And
                | Op::Or
                | Op::Xor
                | Op::Not
                | Op::Shl
                | Op::Lshr
                | Op::Ashr
                | Op::Rotl
                | Op::Rotr
                | Op::Umin
                | Op::Umax
                | Op::Smin
                | Op::Smax
                | Op::UaddSat
                | Op::SaddSat
                | Op::UsubSat
                | Op::SsubSat
                | Op::Clz
                | Op::Ctz
                | Op::Popcnt
                | Op::Bswap
                | Op::Bitrev
                | Op::Icmp
                | Op::Fcmp
                | Op::Select => match view.op(v).info().layout {
                    blaze_lir::op::Layout::Data(blaze_lir::op::Field::Value) => {
                        let Some(op_ix) = view.data.get(v).copied().and_then(|d| usize::try_from(d).ok()) else {
                            return false;
                        };
                        let Some(dst) = stack.get_mut(len) else { return false };
                        *dst = (op_ix, depth - 1);
                        len += 1;
                    }
                    blaze_lir::op::Layout::None | blaze_lir::op::Layout::Data(_) => {}
                    blaze_lir::op::Layout::Extra(fields) => {
                        let Some(off) = view.data.get(v).copied().and_then(|d| usize::try_from(d).ok()) else {
                            return false;
                        };
                        let Some(words) = view.extra.get(off..) else { return false };
                        let Some(&raw_ty) = view.tys.get(v) else { return false };
                        let mut ok = true;
                        let _ = blaze_lir::op::walk(words, fields, Ty(raw_ty), view.tys, &mut |w| {
                            if let blaze_lir::op::Word::Value(u) = w {
                                let Ok(op_ix) = usize::try_from(u) else {
                                    ok = false;
                                    return Ok::<(), ()>(());
                                };
                                if let Some(dst) = stack.get_mut(len) {
                                    *dst = (op_ix, depth - 1);
                                    len += 1;
                                } else {
                                    ok = false;
                                }
                            }
                            Ok::<(), ()>(())
                        });
                        if !ok {
                            return false;
                        }
                    }
                },
                _ => return false,
            }
        }
        true
    }

    /// Whether waiting value `at` is an unadjusted pure constant aggregate (`At::Const` in
    /// `blaze-flow-lower`) that the walk materialized into a scratch temp slot and can safely
    /// end before the suspend and re-materialize on the Ready edge.
    fn remat_const_for(&mut self, at: usize) -> Result<Option<RematConst>, BuildError> {
        let Some(mut cur) = self.val_expr(at) else { return Ok(None) };
        loop {
            if !self.adjust_rows(cur).is_empty() {
                return Ok(None);
            }
            match self.expr(cur)? {
                Expr::Paren(inner) => cur = inner,
                _ => break,
            }
        }
        let Repr::Agg(layout) = self.expr_repr(cur)? else {
            return Ok(None);
        };
        let kind = match self.expr(cur)? {
            Expr::Path(_) => {
                let t = self.expr_ty(cur)?;
                match (self.node_at(cur, t)?, self.expr_def(cur)) {
                    (_, Some(Def::Const(item))) => Some(RematConst::Const { expr: cur, item }),
                    (PNode::Adt(..), Some(Def::Ctor { kind: CtorKind::Unit, variant, .. })) => Some(RematConst::UnitAdt { layout, variant }),
                    (PNode::Adt(..), Some(Def::Adt(_))) => Some(RematConst::UnitAdt { layout, variant: 0 }),
                    _ => None,
                }
            }
            Expr::ConstBlock { .. } => Some(RematConst::ConstBlock { expr: cur }),
            Expr::Lit(Lit::Str) => Some(RematConst::StrLit { expr: cur }),
            Expr::Lit(Lit::CStr) => Some(RematConst::CStrLit { expr: cur }),
            _ => None,
        };
        Ok(kind)
    }

    /// If `x` is an `Op::Load` directly from a named state slot or the coroutine's `state` upvar
    /// pointer (with optional constant `Op::PtrAdd` offsets), returns the base, total byte offset,
    /// and access alignment so the value can be reloaded on the Ready edge without a second state
    /// slot (matching `blaze-flow-lower`'s `settle_operand`, which keeps reference-bearing place
    /// operands in their binding or upvar).
    fn reload_from_state(&self, x: Value) -> Option<(ReloadBase, i32, u8)> {
        let view = self.b.func().view();
        let ix = x.index();
        if ix >= view.len() || view.op(ix) != Op::Load {
            return None;
        }
        let align = view.mem_attrs(ix).map_or(0, |m| m.align);
        let mut o = view.operands(ix);
        let mut ptr = o.value();
        let mut off = o.word().cast_signed();
        for _ in 0..8 {
            let pix = ptr.index();
            if pix >= view.len() || view.op(pix) != Op::PtrAdd {
                break;
            }
            let mut po = view.operands(pix);
            let base = po.value();
            let delta_v = po.value();
            let dix = delta_v.index();
            if dix >= view.len() || view.op(dix) != Op::Iconst {
                return None;
            }
            let delta = view.data.get(dix).copied()?.cast_signed();
            off = off.checked_add(delta)?;
            ptr = base;
        }
        let pix = ptr.index();
        if pix == 1 && pix < view.len() && view.op(pix) == Op::Param {
            return Some((ReloadBase::State(ptr), off, align));
        }
        if pix < view.len() && view.op(pix) == Op::SlotAddr {
            let slot = SlotId(*view.data.get(pix)?);
            if self.slot_is_named(slot) {
                return Some((ReloadBase::Slot(slot), off, align));
            }
        }
        None
    }

    /// Before `.await` `e`'s loop: each value waiting on the stack that is not made again after
    /// a resume, written to the slot of the flow local that holds it. Without a laid state (this
    /// crate's unit tests) nothing is written: the split keeps the values itself, as before.
    pub(super) fn spill_waiting(&mut self, e: ExprId) -> Result<Vec<Spilled, A>, BuildError> {
        let mut out: Vec<Spilled, A> = Vec::new_in(self.alloc);
        if self.names.is_none() {
            return Ok(out);
        }
        for at in self.kept_below()..self.vals.len() {
            let Some(&val) = self.vals.get(at) else { continue };
            if let V::Place(p, 0) = val
                && let Some(slot) = self.whole_slot((p, 0))
                && self.is_temp_slot(slot)
                && !self.slot_is_named(slot)
                && !self.slot_held(slot)
                && self.val_tys.get(at) == Some(&Owns::Nothing)
                && self.vals_slot_count(slot) == 1
                && let Some(kind) = self.remat_const_for(at)?
            {
                self.b.slot_dead(slot);
                self.release_dead_slot(slot);
                out.push(Spilled::Remat { at, kind });
                continue;
            }
            let (x, form) = match val {
                V::None => continue,
                V::Scalar(x) => (x, Form::Scalar),
                V::Place(p, off) => (p, Form::Place(off)),
                V::Unsized(p, off) => (p, Form::Unsized(off)),
            };
            if self.remade(x) {
                continue;
            }
            let ty = self.b.ty(x);
            let bits = ty.bits(PTR_BITS);
            if bits == 0 || bits % 8 != 0 {
                return Err(malformed("a value waiting across an `.await` of no byte width (await_spill.rs)"));
            }
            let bytes = bits / 8;
            let (id, row) = match self.waiting_local(e, self.val_expr(at), bytes) {
                Ok(found) => found,
                Err(BuildError::Unsupported { what, .. }) if what == crate::coroutine_state::UNNAMED_ACROSS => {
                    // With no local of its own, it is read again from the binding or upvar it
                    // came from, or the flow found nothing that reads it after this `.await`
                    // (`(x, match y { Err(e) => { log(e).await; return }, Ok(v) => v })`): left
                    // as it is. One that is read after all is refused by the split, whose state
                    // has no field for it (`CoroutineError::ValueAcrossSuspend`).
                    if let Some((base, off, align)) = self.reload_from_state(x) {
                        out.push(Spilled::Reload { at, base, off, ty, align, form });
                    }
                    continue;
                }
                Err(err) => return Err(err),
            };
            let align = u8::try_from(bytes.next_power_of_two().trailing_zeros()).unwrap_or(4).min(4);
            let slot = match self.spill_slot(e, id)? {
                Some(slot) => slot,
                None => {
                    let slot = self.b.slot(row.size, align, SlotKind::Temp);
                    self.record_spill(id, slot);
                    slot
                }
            };
            let p = self.b.slot_addr(slot);
            self.b.store(Flags::NONE, x, p, 0, MemAttrs::aligned(align));
            out.push(Spilled::Slot { at, slot, ty, form });
        }
        Ok(out)
    }

    /// On an `.await`'s Ready edge: each value [`Walk::spill_waiting`] wrote, read back into its
    /// place on the stack (or re-materialized for a pure constant aggregate).
    pub(super) fn reload_waiting(&mut self, spilled: &[Spilled]) -> Result<(), BuildError> {
        for &s in spilled {
            match s {
                Spilled::Slot { at, slot, ty, form } => {
                    let bytes = ty.bits(PTR_BITS) / 8;
                    let align = u8::try_from(bytes.next_power_of_two().trailing_zeros()).unwrap_or(4).min(4);
                    let p = self.b.slot_addr(slot);
                    let x = self.b.load(ty, Flags::NONE, p, 0, MemAttrs::aligned(align));
                    self.b.slot_dead(slot);
                    if let Some(dst) = self.vals.get_mut(at) {
                        *dst = match form {
                            Form::Scalar => V::Scalar(x),
                            Form::Place(off) => V::Place(x, off),
                            Form::Unsized(off) => V::Unsized(x, off),
                        };
                    }
                }
                Spilled::Reload { at, base, off, ty, align, form } => {
                    let p = match base {
                        ReloadBase::Slot(slot) => self.b.slot_addr(slot),
                        ReloadBase::State(state) => state,
                    };
                    let x = self.b.load(ty, Flags::NONE, p, off, MemAttrs::aligned(align));
                    if let Some(dst) = self.vals.get_mut(at) {
                        *dst = match form {
                            Form::Scalar => V::Scalar(x),
                            Form::Place(poff) => V::Place(x, poff),
                            Form::Unsized(poff) => V::Unsized(x, poff),
                        };
                    }
                }
                Spilled::Remat { at, kind } => {
                    let v = match kind {
                        RematConst::UnitAdt { layout, variant } => {
                            let (_, _, tag) = self.variant_rows(layout, variant)?;
                            let dst = self.temp(Repr::Agg(layout));
                            self.write_tag(tag, variant, dst);
                            V::Place(dst.0, dst.1)
                        }
                        RematConst::Const { expr, item } => self.const_value(expr, item)?,
                        RematConst::ConstBlock { expr } => {
                            let adts = self.adts;
                            let owner = self.body.owner;
                            let record = adts.const_block_record(owner, expr, self.args).ok_or(BuildError::NoConstBlockValue { expr, owner })?;
                            self.const_record_value(expr, record)?
                        }
                        RematConst::StrLit { expr } => self.str_lit(expr)?,
                        RematConst::CStrLit { expr } => self.c_str_lit(expr)?,
                    };
                    if let Some(dst) = self.vals.get_mut(at) {
                        *dst = v;
                    }
                }
            }
        }
        Ok(())
    }
}
