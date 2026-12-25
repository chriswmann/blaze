//! Structs and tuples whose last field is unsized: `struct Packet { tag: u16, body: [u8] }`,
//! core's `CStr { inner: [c_char] }` and `ByteStr(pub [u8])`.
//!
//! The Reference, "Dynamically Sized Types": "Structs may contain a DST as the last field; this
//! makes the struct itself a DST", and "Pointer types to DSTs are sized but have twice the size
//! of the size of pointers to sized types": "Pointers to slices and `str` also store the number
//! of elements". So such a struct is never held by value; a place of it exists only behind a
//! wide pointer, whose second word is its tail's length.
//!
//! "Type layout", "The `Rust` representation" and "The `C` representation": the fields before
//! the tail are placed at fixed offsets, and the tail at the next offset that is a multiple of
//! its alignment; a slice `[T]`'s alignment is `T`'s and `str`'s is 1, both known statically,
//! so the tail's offset is fixed too (`ls`, layout.rs `univariant`, keeps the unsized field last
//! and places it so). A `dyn Trait` tail's alignment is the vtable's, a run-time value: its
//! offset is the prefix's end rounded up to the vtable's word 2 where the tail is reached
//! (crate::dyn_tail); the wide pointer's second word is then the vtable. The size of a value is a
//! function of its length: `Layouts::size_of_val` (the prefix, plus `len` strides, rounded up
//! to the alignment).
//!
//! The walk (walk.rs "Unsized places") holds the place of an unsized value as the memory of the
//! wide pointer that reached it (`V::Unsized`). Through it:
//! - `(*p).f` for a sized field `f` is the ordinary place at the pointer's address plus `f`'s
//!   offset;
//! - `(*p).tail` is again an unsized place: a new wide pointer (the address plus the tail's
//!   offset, the same length) in a fresh slot, so `&(*p).tail` is that wide pointer and
//!   `(*p).tail[i]` indexes it (walk.rs `index_place`);
//! - a `#[repr(transparent)]` wrapper over `[T]` or `str` has its tail at offset 0, so a cast
//!   between `&Wrapper` and `&[T]` keeps both words unchanged.
//!
//! Every by-value use of such a struct is refused BY NAME at the expression (`repr`:
//! `UNSIZED_BY_VALUE`), never laid out as a sized value.

use core::alloc::Allocator;

use blaze_own::Vec;
use blaze_lir::{Flags, Ty, Value};
use blaze_lir::builder::MemAttrs;
use blaze_typeck::{Expr, ExprId, PNode, PTy};

use super::slice_glue::ty_error;
use super::unwind_ladder::DropStep;
use super::{Shape, TyErr, V, Walk, malformed, unsupported};
use crate::BuildError;
use crate::instance::Instance;
use crate::layout::Tail;

/// The refusal of a struct or tuple with an unsized tail used by value.
pub(super) const UNSIZED_BY_VALUE: &str = "a struct or tuple whose last field is unsized (a slice, `str` or `dyn` tail) held by \
                                           value: the Reference, \"Dynamically Sized Types\": it exists only behind a \
                                           pointer";

impl<A: Allocator + Copy> Walk<'_, '_, '_, A> {
    /// Whether walk layout row `l` is a struct or tuple whose last field is unsized (its row in
    /// `layout_fields` holds the tail's offset and no representation).
    pub(super) fn has_unsized_tail(&self, l: u32) -> bool {
        self.unsized_tails.contains(&l)
    }

    /// Whether ground type `g` is unsized: a slice, `str`, a trait object, or a struct or tuple
    /// ending in one (its `ls` layout's tail). The one predicate for "a place of `g` is held as
    /// the memory of the wide pointer that reached it, never as a thin address" (rule 30): a
    /// test of `Slice | Str` alone misses `CStr { inner: [c_char] }`.
    pub(super) fn is_unsized(&mut self, g: PTy) -> Result<bool, TyErr> {
        let id = self.ls_of(g)?;
        Ok(self.ls.get(id).tail != Tail::Sized)
    }

    /// Whether expression `e`'s adjusted type is unsized ([`Self::is_unsized`]).
    pub(super) fn expr_is_unsized(&mut self, e: ExprId) -> Result<bool, BuildError> {
        let t = self.adjusted_ty(e)?;
        let g = self.ground_ty(t).map_err(|error| Self::ty_err(e, error))?;
        self.is_unsized(g).map_err(|error| Self::ty_err(e, error))
    }

    /// The place of a field of the unsized struct or tuple of ground type `g` whose wide
    /// pointer is in memory at `w`; the field is at `field_off`, and is the unsized tail when
    /// `tail`. A sized field is the ordinary place at the struct's address plus its offset; the
    /// tail is a new wide pointer (that address plus the tail's offset, rounded up at run time
    /// for a `dyn` tail, and the same metadata) in a fresh slot, whose memory is returned. The
    /// one home of both for expressions (`unsized_field`) and patterns (matches.rs `parts`).
    pub(super) fn unsized_part(&mut self, g: PTy, w: (Value, i32), field_off: i32, tail: bool) -> Result<(Value, i32), TyErr> {
        // Word 0 of the wide pointer: the struct's address.
        let addr = self.b.load(Ty::PTR, Flags::NONE, w.0, w.1, MemAttrs::aligned(3));
        if !tail {
            return Ok((addr, field_off));
        }
        // A `dyn` tail's offset is rounded up to its run-time alignment, the vtable's or a
        // nested struct's (crate::dyn_tail).
        let ls_id = self.ls_of(g)?;
        let dyn_prefix = self.ls.dyn_chain(ls_id);
        let meta = self.b.load(Ty::I64, Flags::NONE, w.0, w.1 + 8, MemAttrs::aligned(3));
        let to_tail = match dyn_prefix {
            None => self.address((addr, field_off)),
            Some(prefix) => {
                let vtable = self.b.load(Ty::PTR, Flags::NONE, w.0, w.1 + 8, MemAttrs::aligned(3));
                let off = crate::dyn_tail::tail_offset(&mut self.b, prefix, vtable);
                self.b.ptr_add(Flags::INBOUNDS, addr, off)
            }
        };
        let slot = self.temp_slot(16, 3);
        let to = self.b.slot_addr(slot);
        self.b.store(Flags::NONE, to_tail, to, 0, MemAttrs::aligned(3));
        self.b.store(Flags::NONE, meta, to, 8, MemAttrs::aligned(3));
        Ok((to, 0))
    }

    /// Field expression `e` of the unsized place on top of the value stack (`V::Unsized`, the
    /// memory of the wide pointer that reached it): as a place (`as_place`) or its value.
    pub(super) fn unsized_field(&mut self, e: ExprId, as_place: bool) -> Result<(), BuildError> {
        let base = match self.expr(e)? {
            Expr::Field { base, .. } | Expr::TupleField { base, .. } => base,
            _ => return Err(malformed("a field's task on another expression")),
        };
        let col = self.checked.fields.column::<0>();
        let row = col.binary_search(&e).map_err(|_| malformed("a field access without its record row"))?;
        let at = self.checked.fields.column::<2>()[row];
        let t = self.adjusted_ty(base)?;
        let g = self.ground_ty(t).map_err(|error| Self::ty_err(base, error))?;
        let l = self.layout(g).map_err(|error| Self::ty_err(base, error))?;
        if !self.has_unsized_tail(l) {
            return Err(unsupported(base, "a field of an unsized place that is not a struct or tuple ending in a slice, `str` or `dyn`"));
        }
        let Shape::Fields { first, len } = self.layouts[l as usize].shape else {
            return Err(malformed("an unsized aggregate that is not a struct or a tuple"));
        };
        if at >= len {
            return Err(malformed("a field index past its aggregate's fields"));
        }
        let (_, field_off, repr) = self.layout_fields[(first + at) as usize];
        let field_off = i32::try_from(field_off).map_err(|_| unsupported(e, "a field at 2 GiB or more"))?;
        let V::Unsized(w, woff) = self.pop()? else {
            return Err(malformed("an unsized field without its unsized place"));
        };
        let tail = at + 1 == len;
        if tail && !as_place {
            return Err(unsupported(e, "an unsized field (a slice, `str` or `dyn` tail) held by value"));
        }
        let (to, to_off) = self.unsized_part(g, (w, woff), field_off, tail).map_err(|error| Self::ty_err(base, error))?;
        let v = if tail {
            V::Unsized(to, to_off)
        } else if as_place {
            V::Place(to, to_off)
        } else {
            // The check refuses a move out of a place behind a reference; a field that needs
            // drop read here would be one.
            if self.repr_needs_drop(repr) {
                return Err(unsupported(e, "a move out of a field behind a pointer whose type needs drop"));
            }
            self.load(repr, (to, to_off))
        };
        self.push_val(v, None);
        Ok(())
    }

    /// The drop glue of the struct or tuple of ground type `g` with an unsized tail, `w` the
    /// address of the wide pointer to it (the Reference, "Destructors"): its own `Drop::drop`,
    /// its sized fields in order, then its tail, which may be such a struct again: that one's
    /// `Drop`, fields and tail follow in the same list, so each step's landing owes all after it.
    pub(super) fn unsized_glue(&mut self, g: PTy, w: Value) -> Result<(), BuildError> {
        let mut steps = Vec::with_capacity_in(4, self.alloc);
        let (mut g, mut w) = (g, w);
        loop {
            match self.ground_node(g).map_err(ty_error)? {
                PNode::Dynamic(_) => {
                    let data = self.b.load(Ty::PTR, Flags::NONE, w, 0, MemAttrs::aligned(3));
                    let vt = self.b.load(Ty::PTR, Flags::NONE, w, 8, MemAttrs::aligned(3));
                    steps.push(DropStep::DynGlue { data, vt });
                    break;
                }
                PNode::Str => break,
                PNode::Slice(elem) => {
                    if self.needs_drop(elem).map_err(ty_error)? {
                        let repr = self.repr(elem).map_err(ty_error)?;
                        let (stride, _) = self.size_align(repr);
                        let data = self.b.load(Ty::PTR, Flags::NONE, w, 0, MemAttrs::aligned(3));
                        let len = self.b.load(Ty::I64, Flags::NONE, w, 8, MemAttrs::aligned(3));
                        let from = self.b.iconst(Ty::I64, 0);
                        steps.push(DropStep::Elements { elem, data, from, len, stride });
                    }
                    break;
                }
                _ => {}
            }
            let l = self.layout(g).map_err(ty_error)?;
            if !self.has_unsized_tail(l) {
                return Err(malformed("the unsized glue asked of a sized type"));
            }
            let layout = &self.layouts[l as usize];
            let (needs_drop, shape, drop_fn) = (layout.needs_drop, layout.shape, layout.drop_fn);
            // Nothing below drops: `ManuallyDrop` keeps its field, whatever its tail needs.
            if !needs_drop {
                break;
            }
            let Shape::Fields { first, len } = shape else {
                return Err(malformed("an unsized aggregate that is not a struct or a tuple"));
            };
            let last = first.checked_add(len).and_then(|end| end.checked_sub(1)).ok_or(malformed("an unsized aggregate with no field"))?;
            let addr = self.b.load(Ty::PTR, Flags::NONE, w, 0, MemAttrs::aligned(3));
            if let Some(item) = drop_fn {
                let id = self.ls_of(g).map_err(ty_error)?;
                let ty = if self.ls.dyn_chain(id).is_some() { Ty::PTR } else { Ty::I64 };
                let meta = self.b.load(ty, Flags::NONE, w, 8, MemAttrs::aligned(3));
                let args = self.ground.intern_list(&[g]).map_err(|_| malformed("the ground table is full"))?;
                steps.push(DropStep::Impl { instance: Instance { item, args }, p: addr, meta: Some((meta, ty)) });
            }
            for row in first..last {
                let (_, off, repr) = self.layout_fields[row as usize];
                if self.repr_needs_drop(repr) {
                    let off = i32::try_from(off).map_err(|_| malformed("a field offset past i32"))?;
                    steps.push(DropStep::Field { g: self.layout_field_tys[row as usize], at: (addr, off) });
                }
            }
            let off = i32::try_from(self.layout_fields[last as usize].1).map_err(|_| malformed("a field offset past i32"))?;
            let tail = self.layout_field_tys[last as usize];
            let (to, to_off) = self.unsized_part(g, (w, 0), off, true).map_err(ty_error)?;
            g = tail;
            w = self.address((to, to_off));
        }
        self.drops_with_ladder(&steps, false)
    }
}
