//! A ground type's name as text: the one printer of `core::intrinsics::type_name` (evaluated by
//! blaze-consteval in core's `const { intrinsics::type_name::<T>() }`) and of the messages of
//! the validity assertions (`assert_inhabited` and its siblings, intrinsics/validity.rs).
//!
//! The pinned core, library/core/src/any.rs, `type_name`: "Returns the name of a type as a
//! string slice ... The returned string must not be considered to be a unique identifier of a
//! type ... the output may change between versions of the compiler". So the form is ours, and
//! it is the one a reader of a diagnostic expects: every item by its full path from its crate
//! (`core::option::Option<i32>`), its generic arguments in order (all of them: a defaulted
//! argument is printed too), no lifetimes; `&str`, `&mut T`, `*const T`, `[T; N]` with the
//! length's value, `[T]`, `(A, B)`, `(A,)`, `()`, `!`, `fn(A) -> R` (with `unsafe ` and
//! `extern "C" ` when the header says so; no `-> ()`), `dyn core::fmt::Debug + core::marker::Send`
//! with a projection as `<Item = u8>`, a fn item as its path and arguments, and a closure or an
//! async block as `<owner path>::{{closure}}`.
//!
//! Deterministic: the text is a function of the ground table and the names alone. No
//! recursion: one work stack of pieces, each node pushing its pieces in reverse. Bounded: the
//! text stops at [`MAX_TEXT`] bytes with [`TypeNameError::TooLong`] (a type of shared parts can
//! print exponentially long).

use core::alloc::Allocator;
use core::fmt::{self, Write as _};

use blaze_own::String;
use blaze_typeck::{FloatTy, IntTy, ItemKey, Mutbl, Name, PNode, PTy, PTys, UintTy};

/// The longest name printed: 1 MiB.
pub const MAX_TEXT: usize = 1 << 20;

/// What the printer reads besides the ground table: the paths of items and the text of names.
pub trait TypeNames {
    /// Gives `item`'s full path (`core::option::Option`, `my_crate::main`) to `out` and says
    /// `true`; `false` when the item has no path this world can give (`out` not called).
    fn item_path(&self, item: ItemKey, out: &mut dyn FnMut(&str)) -> bool;

    /// Gives the text of `name`, an associated type `trait_` declares (`Item` in
    /// `dyn Iterator<Item = u8>`), to `out` and says `true`; `false` when it declares none so
    /// named, and such a `dyn` type is refused naming the name.
    fn assoc_name(&self, trait_: ItemKey, name: Name, out: &mut dyn FnMut(&str)) -> bool;

    /// How many of ADT or trait `item`'s generic arguments `args` (types of `ground`; a trait's
    /// without its `Self`) are printed: those at the end that are their parameters' defaults are
    /// not (`Vec<u8>`, never `Vec<u8, Global>`), as rustc's `own_args_no_defaults` leaves them
    /// out. [`printed_args`] decides it from the defaults. `None`: `item`'s head is not made.
    fn args_printed(&self, item: ItemKey, args: &[PTy], ground: PTys<'_>) -> Option<usize>;

    /// Whether `trait_` is `Fn`, `FnMut` or `FnOnce`, which a `dyn` type prints with its inputs
    /// in parentheses (`dyn core::ops::function::Fn(u8) -> u16`).
    fn is_fn_trait(&self, trait_: ItemKey) -> bool;

    /// Gives the display name of variant `variant` (0-based declaration index, with leading `r#`
    /// stripped for raw identifiers) of enum `adt` to `out` and says `true`; `false` when `adt`
    /// is not an enum or `variant` is out of range.
    fn variant_name(&self, adt: ItemKey, variant: u32, out: &mut dyn FnMut(&str)) -> bool {
        let _ = (adt, variant, out);
        false
    }

    /// Gives the identifier of field `field` (0-based declaration index, leading `r#` stripped)
    /// of variant `variant` (a struct's or union's one variant is 0) of `adt` to `out` and says
    /// `true`; `false` when out of range or the field is unnamed (a tuple field: its name is its
    /// index, which the caller prints without asking). The default: `false`, and
    /// `field_representing_type_name` of a named field is refused naming the ADT.
    fn field_name(&self, adt: ItemKey, variant: u32, field: u32, out: &mut dyn FnMut(&str)) -> bool {
        let _ = (adt, variant, field, out);
        false
    }
}

/// Why a type's name was not printed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeNameError {
    /// The names gave no path for this item.
    NoPath { item: ItemKey },
    /// The names gave no text for this associated type's name.
    NoName { name: Name },
    /// This item's head, which says its parameters' defaults, is not made
    /// ([`TypeNames::args_printed`]): made, the name is asked again.
    NoHead { item: ItemKey },
    /// A node a ground type does not hold (a parameter, an alias, an opaque type, a hole), or a
    /// form not printed (a pattern type, an enum-valued const argument): named.
    NotGround { ty: PTy, what: &'static str },
    /// A type or list past the ground table.
    PastTable { ty: PTy },
    /// Past [`MAX_TEXT`] bytes.
    TooLong,
}

impl TypeNameError {
    /// The kind, as a fixed phrase (for a refusal that carries only a `&'static str`).
    pub const fn what(&self) -> &'static str {
        match self {
            TypeNameError::NoPath { .. } => "a type's name: an item the names give no path for",
            TypeNameError::NoName { .. } => "a type's name: an associated type's name the names give no text for",
            TypeNameError::NoHead { .. } => "a type's name: an item whose head is not made",
            TypeNameError::NotGround { what, .. } => what,
            TypeNameError::PastTable { .. } => "a type's name: a type past the ground table",
            TypeNameError::TooLong => "a type's name longer than 1 MiB",
        }
    }
}

impl fmt::Display for TypeNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TypeNameError::NoPath { item } => write!(f, "the name of a type: item {:#x} has no path to print", item.0),
            TypeNameError::NoName { name } => write!(f, "the name of a type: associated type name {:#x} has no text to print", name.0),
            TypeNameError::NoHead { item } => write!(f, "the name of a type: the head of item {:#x} is not made, so its parameters' defaults are not known", item.0),
            TypeNameError::NotGround { ty, what } => write!(f, "the name of type {}: {what}", ty.0),
            TypeNameError::PastTable { ty } => write!(f, "the name of a type: type {} is past the ground table", ty.0),
            TypeNameError::TooLong => write!(f, "the name of a type: longer than {MAX_TEXT} bytes"),
        }
    }
}

impl core::error::Error for TypeNameError {}

/// One piece of the text still to write.
#[derive(Clone, Copy)]
enum Piece {
    Ty(PTy),
    Text(&'static str),
    Path(ItemKey),
    /// The associated type `name` of trait `trait_`.
    Assoc { trait_: ItemKey, name: Name },
    /// The value of the bits `bits` at type `ty`.
    Value { ty: PTy, bits: u128 },
}

/// How many of `args` (types of `ground`) are printed ([`TypeNames::args_printed`]): all but
/// those at the end equal to their parameters' `defaults` (types of `from`, one per argument)
/// at `args`. Parameter `first` is the first argument's: 1 for a trait, whose `Self` is not in
/// `args`, so a default naming `Self` is always printed, as is one written as a projection.
pub fn printed_args(defaults: &[Option<PTy>], from: PTys<'_>, first: u32, args: &[PTy], ground: PTys<'_>, scratch: blaze_own::Alloc<'_>) -> usize {
    let mut n = args.len();
    while let Some(k) = n.checked_sub(1)
        && let (Some(&arg), Some(&Some(default))) = (args.get(k), defaults.get(k))
        && same_at(from, default, first, args, ground, arg, scratch)
    {
        n = k;
    }
    n
}

/// Whether `default` of `from`, its parameters replaced by `args`, is `arg` of `ground`.
fn same_at(from: PTys<'_>, default: PTy, first: u32, args: &[PTy], ground: PTys<'_>, arg: PTy, scratch: blaze_own::Alloc<'_>) -> bool {
    let mut pairs: blaze_own::Vec<(PTy, PTy), blaze_own::Alloc<'_>> = blaze_own::Vec::new_in(scratch);
    let (mut a, mut b) = (blaze_own::Vec::new_in(scratch), blaze_own::Vec::new_in(scratch));
    pairs.push((default, arg));
    while let Some((d, g)) = pairs.pop() {
        let (Some(&dn), Some(&gn)) = (from.get(d), ground.get(g)) else { return false };
        if let PNode::Param(i) | PNode::ConstParam(i) = dn {
            let at = i.checked_sub(first).and_then(|i| args.get(i as usize));
            // One table holds each type once, so its index is its identity.
            if at != Some(&g) {
                return false;
            }
            continue;
        }
        let (Ok(dh), Ok(gh)) = (crate::instance::node_head(dn), crate::instance::node_head(gn)) else { return false };
        a.clear();
        b.clear();
        if dh != gh || crate::instance::each_child(from, dn, &mut a).is_err() || crate::instance::each_child(ground, gn, &mut b).is_err() || a.len() != b.len() {
            return false;
        }
        pairs.extend(a.iter().copied().zip(b.iter().copied()));
    }
    true
}

/// `ty` (of ground table `tys`) printed as `type_name` prints it, in `alloc`.
pub fn type_name_text<A: Allocator + Copy>(tys: PTys<'_>, ty: PTy, names: &dyn TypeNames, alloc: A) -> Result<String<A>, TypeNameError> {
    let mut out = String::new_in(alloc);
    let mut stack: Vec<Piece, A> = Vec::new_in(alloc);
    // One node's pieces in reading order, pushed onto `stack` reversed.
    let mut seq: Vec<Piece, A> = Vec::new_in(alloc);
    stack.push(Piece::Ty(ty));
    while let Some(piece) = stack.pop() {
        match piece {
            Piece::Text(t) => out.push_str(t),
            Piece::Path(item) => {
                if !names.item_path(item, &mut |p| out.push_str(p)) {
                    return Err(TypeNameError::NoPath { item });
                }
            }
            Piece::Assoc { trait_, name } => {
                if !names.assoc_name(trait_, name, &mut |p| out.push_str(p)) {
                    return Err(TypeNameError::NoName { name });
                }
            }
            Piece::Value { ty, bits } => value(&mut out, tys, ty, bits)?,
            Piece::Ty(t) => {
                seq.clear();
                node(tys, t, names, &mut out, &mut seq)?;
                for &p in seq.iter().rev() {
                    stack.push(p);
                }
            }
        }
        if out.len() > MAX_TEXT {
            return Err(TypeNameError::TooLong);
        }
    }
    Ok(out)
}

/// The arguments of `item` that are printed ([`TypeNames::args_printed`]).
fn printed<'t>(names: &dyn TypeNames, tys: PTys<'_>, item: ItemKey, args: &'t [PTy]) -> Result<&'t [PTy], TypeNameError> {
    if args.is_empty() {
        return Ok(args);
    }
    let n = names.args_printed(item, args, tys).ok_or(TypeNameError::NoHead { item })?;
    Ok(args.get(..n).unwrap_or(args))
}

/// `(u8, i32) -> u16` in reading order: the output left out when it is `()`.
fn signature<A: Allocator>(tys: PTys<'_>, inputs: &[PTy], output: PTy, seq: &mut Vec<Piece, A>) {
    seq.push(Piece::Text("("));
    for (k, &p) in inputs.iter().enumerate() {
        if k > 0 {
            seq.push(Piece::Text(", "));
        }
        seq.push(Piece::Ty(p));
    }
    seq.push(Piece::Text(")"));
    let unit = matches!(tys.get(output), Some(PNode::Tuple(u)) if tys.list(*u).map_or(false, |x| x.is_empty()));
    if !unit {
        seq.push(Piece::Text(" -> "));
        seq.push(Piece::Ty(output));
    }
}

/// Writes `t`'s leaves straight into `out`, or puts its pieces in `seq` in reading order.
fn node<A: Allocator>(tys: PTys<'_>, t: PTy, names: &dyn TypeNames, out: &mut String<A>, seq: &mut Vec<Piece, A>) -> Result<(), TypeNameError> {
    let past = TypeNameError::PastTable { ty: t };
    let list = |l| tys.list(l).map_err(|_| past);
    let not = |what| Err(TypeNameError::NotGround { ty: t, what });
    let text = |seq: &mut Vec<Piece, A>, s: &'static str| seq.push(Piece::Text(s));
    match *tys.get(t).ok_or(past)? {
        PNode::Bool => out.push_str("bool"),
        PNode::Char => out.push_str("char"),
        PNode::Str => out.push_str("str"),
        PNode::Never => out.push_str("!"),
        PNode::Int(i) => out.push_str(int_name(i)),
        PNode::Uint(u) => out.push_str(uint_name(u)),
        PNode::Float(f) => out.push_str(float_name(f)),
        PNode::Tuple(l) => {
            let parts = list(l)?;
            text(seq, "(");
            for (k, &p) in parts.iter().enumerate() {
                if k > 0 {
                    text(seq, ", ");
                }
                seq.push(Piece::Ty(p));
            }
            // A one-tuple keeps its comma: `(u8,)`.
            text(seq, if parts.len() == 1 { ",)" } else { ")" });
        }
        PNode::Record(_, l) => {
            let parts = list(l)?;
            text(seq, "record(");
            for (k, &p) in parts.iter().enumerate() {
                if k > 0 {
                    text(seq, ", ");
                }
                seq.push(Piece::Ty(p));
            }
            text(seq, ")");
        }
        PNode::Union(l) => {
            let parts = list(l)?;
            text(seq, "union(");
            for (k, &p) in parts.iter().enumerate() {
                if k > 0 {
                    text(seq, " | ");
                }
                seq.push(Piece::Ty(p));
            }
            text(seq, ")");
        }
        PNode::Ref(m, p) => {
            text(seq, if m == Mutbl::Mut { "&mut " } else { "&" });
            seq.push(Piece::Ty(p));
        }
        PNode::Ptr(m, p) => {
            text(seq, if m == Mutbl::Mut { "*mut " } else { "*const " });
            seq.push(Piece::Ty(p));
        }
        PNode::Array(e, n) => {
            text(seq, "[");
            seq.push(Piece::Ty(e));
            text(seq, "; ");
            seq.push(Piece::Ty(n));
            text(seq, "]");
        }
        PNode::Slice(e) => {
            text(seq, "[");
            seq.push(Piece::Ty(e));
            text(seq, "]");
        }
        PNode::Adt(item, l) => {
            seq.push(Piece::Path(item));
            args(seq, printed(names, tys, item, list(l)?)?);
        }
        // A fn's parameters have no defaults.
        PNode::FnDef(item, l) => {
            seq.push(Piece::Path(item));
            args(seq, list(l)?);
        }
        PNode::Closure { owner, .. } | PNode::Coroutine { owner, .. } => {
            seq.push(Piece::Path(owner));
            text(seq, "::{{closure}}");
        }
        PNode::FnPtr(l, header) => {
            let parts = list(l)?;
            let (&output, inputs) = parts.split_last().ok_or(past)?;
            let bits = header.bits();
            if bits & 0x80 != 0 {
                text(seq, "unsafe ");
            }
            // `FnPtrHeader::bits`'s ABI numbering (blaze-solve term.rs).
            match bits & 0x3f {
                0 => {}
                1 => text(seq, "extern \"C\" "),
                2 => text(seq, "extern \"C-unwind\" "),
                3 => text(seq, "extern \"system\" "),
                4 => text(seq, "extern \"system-unwind\" "),
                5 => text(seq, "extern \"rust-call\" "),
                _ => return not("a fn pointer of an ABI the printer does not name"),
            }
            text(seq, "fn(");
            for (k, &p) in inputs.iter().enumerate() {
                if k > 0 {
                    text(seq, ", ");
                }
                seq.push(Piece::Ty(p));
            }
            // A C-variadic pointer's `...` after its named inputs, as rustc's `type_name` prints it.
            if header.c_variadic {
                text(seq, if inputs.is_empty() { "..." } else { ", ..." });
            }
            text(seq, ")");
            let unit = matches!(tys.get(output), Some(PNode::Tuple(u)) if tys.list(*u).map_or(false, |x| x.is_empty()));
            if !unit {
                text(seq, " -> ");
                seq.push(Piece::Ty(output));
            }
        }
        PNode::Dynamic(l) => {
            text(seq, "dyn ");
            let preds = list(l)?;
            // The principal and its projections share one argument list; the auto traits
            // follow, ` + ` between each (the one order `PortableTys::dynamic` makes).
            let mut first = true;
            for &p in preds {
                match *tys.get(p).ok_or(TypeNameError::PastTable { ty: p })? {
                    PNode::ExTrait(item, al) => {
                        seq.push(Piece::Path(item));
                        let a = list(al)?;
                        // Its projections are the predicates right after it.
                        let mut bound = preds.iter().skip(1).filter_map(|&q| match tys.get(q) {
                            Some(PNode::ExProj { term, .. }) => Some(*term),
                            _ => None,
                        });
                        let one = match (bound.next(), bound.next()) {
                            (Some(term), None) => Some(term),
                            _ => None,
                        };
                        // `Fn(u8) -> u16`: the inputs, and the one bound type unless it is `()`.
                        if let (&[inputs], Some(output)) = (a, one)
                            && let Some(&PNode::Tuple(inputs)) = tys.get(inputs)
                            && names.is_fn_trait(item)
                        {
                            signature(tys, list(inputs)?, output, seq);
                            first = false;
                            continue;
                        }
                        let a = printed(names, tys, item, a)?;
                        let binds = preds.iter().skip(1).any(|&q| matches!(tys.get(q), Some(PNode::ExProj { .. })));
                        if !a.is_empty() || binds {
                            text(seq, "<");
                            for (k, &x) in a.iter().enumerate() {
                                if k > 0 {
                                    text(seq, ", ");
                                }
                                seq.push(Piece::Ty(x));
                            }
                            let mut k = a.len();
                            for &q in preds.iter().skip(1) {
                                if let Some(PNode::ExProj { trait_, name, term, .. }) = tys.get(q) {
                                    if k > 0 {
                                        text(seq, ", ");
                                    }
                                    seq.push(Piece::Assoc { trait_: *trait_, name: *name });
                                    text(seq, " = ");
                                    seq.push(Piece::Ty(*term));
                                    k += 1;
                                }
                            }
                            text(seq, ">");
                        }
                        first = false;
                    }
                    PNode::ExProj { .. } => {
                        // Printed in the principal's list above; with no principal there is
                        // no trait to bind it to.
                        if first {
                            return not("a `dyn` type with a projection and no principal trait");
                        }
                    }
                    PNode::ExAuto(item) => {
                        if !first {
                            text(seq, " + ");
                        }
                        seq.push(Piece::Path(item));
                        first = false;
                    }
                    _ => return not("a `dyn` type's predicate that is not a trait, a projection or an auto trait"),
                }
            }
        }
        PNode::ConstValue { ty, bits } => return value(out, tys, ty, bits),
        // `pattern_type!(u32 is 0..=9)`: the ranges as the canonical node holds them, ascending, one
        // that wraps past its type's maximum as its two halves; an end at the maximum is not
        // written, and a pointer's range is `!null`.
        PNode::Pat(base, ranges) => {
            let ends = list(ranges)?;
            text(seq, "pattern_type!(");
            seq.push(Piece::Ty(base));
            text(seq, " is ");
            if matches!(tys.get(base), Some(PNode::Ptr(..))) {
                text(seq, "!null)");
                return Ok(());
            }
            // Each range as distances from the type's minimum, where a range that does not wrap is
            // in order.
            let mut spans = [(0u128, 0u128); 2 * blaze_typeck::MAX_PATTERN_RANGES];
            let (mut n, mut limits) = (0, None);
            for pair in ends.chunks(2) {
                let &[start, end] = pair else { return not("a pattern type over a set of constants") };
                let (Some(&PNode::ConstValue { ty, bits: start }), Some(&PNode::ConstValue { bits: end, .. })) = (tys.get(start), tys.get(end)) else {
                    return not("a pattern type over a set of constants");
                };
                let ones = |bits: u32| u128::MAX >> (128 - bits);
                let (min, most, mask) = match tys.get(ty) {
                    Some(&PNode::Int(i)) => (1u128 << (int_bits(i) - 1), ones(int_bits(i)), ones(int_bits(i))),
                    Some(&PNode::Uint(u)) => (0, ones(uint_bits(u)), ones(uint_bits(u))),
                    Some(PNode::Char) => (0, 0x10_ffff, u128::from(u32::MAX)),
                    _ => return not("a pattern type over a base that is no integer, `char` or pointer"),
                };
                limits = Some((ty, min, most, mask));
                let (from, to) = (start.wrapping_sub(min) & mask, end.wrapping_sub(min) & mask);
                let halves: &[(u128, u128)] = if from <= to { &[(from, to)] } else { &[(0, to), (from, most)] };
                for &half in halves {
                    *spans.get_mut(n).ok_or(TypeNameError::NotGround { ty: t, what: "a pattern type of more ranges than a node holds" })? = half;
                    n += 1;
                }
            }
            let Some((ty, min, most, mask)) = limits else { return not("a pattern type with no range") };
            spans[..n].sort_unstable();
            for (k, &(from, to)) in spans[..n].iter().enumerate() {
                if k > 0 {
                    text(seq, " | ");
                }
                seq.push(Piece::Value { ty, bits: from.wrapping_add(min) & mask });
                text(seq, "..");
                if to != most {
                    text(seq, "=");
                    seq.push(Piece::Value { ty, bits: to.wrapping_add(min) & mask });
                }
            }
            text(seq, ")");
        }
        PNode::Param(_) => return not("a generic parameter (the type is not ground)"),
        PNode::ConstParam(_) => return not("a const generic parameter (the type is not ground)"),
        PNode::Alias { .. } => return not("a projection not normalized (the type is not ground)"),
        PNode::Opaque(..) => return not("an opaque type not revealed (the type is not ground)"),
        PNode::Future(..) => return not("a body's own async block type (not a ground type)"),
        PNode::Infer => return not("a hole `_` (not a ground type)"),
        PNode::Error => return not("the error type"),
        PNode::ExTrait(..) | PNode::ExProj { .. } | PNode::ExAuto(_) => return not("a `dyn` predicate outside its `dyn` type"),
        // An extern type is named by its path, as an ADT with no arguments.
        PNode::Foreign(item) => seq.push(Piece::Path(item)),
    }
    Ok(())
}

/// `<a, b>` after a path, nothing for no arguments.
fn args<A: Allocator>(seq: &mut Vec<Piece, A>, list: &[PTy]) {
    if list.is_empty() {
        return;
    }
    seq.push(Piece::Text("<"));
    for (k, &p) in list.iter().enumerate() {
        if k > 0 {
            seq.push(Piece::Text(", "));
        }
        seq.push(Piece::Ty(p));
    }
    seq.push(Piece::Text(">"));
}

const fn int_name(i: IntTy) -> &'static str {
    match i {
        IntTy::Isize => "isize",
        IntTy::I8 => "i8",
        IntTy::I16 => "i16",
        IntTy::I32 => "i32",
        IntTy::I64 => "i64",
        IntTy::I128 => "i128",
    }
}

/// The value of the bits `bits` at type `ty`, as a const argument is written.
fn value<A: Allocator>(out: &mut String<A>, tys: PTys<'_>, ty: PTy, bits: u128) -> Result<(), TypeNameError> {
    let not = |what| Err(TypeNameError::NotGround { ty, what });
    match *tys.get(ty).ok_or(TypeNameError::PastTable { ty })? {
        PNode::Bool => out.push_str(if bits != 0 { "true" } else { "false" }),
        PNode::Uint(_) => {
            let _ = write!(out, "{bits}");
        }
        PNode::Int(i) => {
            let w = int_bits(i);
            let v = if w == 128 { bits as i128 } else { ((bits << (128 - w)) as i128) >> (128 - w) };
            let _ = write!(out, "{v}");
        }
        PNode::Char => match u32::try_from(bits).ok().and_then(char::from_u32) {
            Some(c) => {
                let _ = write!(out, "'{}'", c.escape_debug());
            }
            None => return not("a `char` const argument that is not a char"),
        },
        _ => return not("a const argument of an enum type (`adt_const_params`)"),
    }
    Ok(())
}

const fn uint_bits(u: UintTy) -> u32 {
    match u {
        UintTy::U8 => 8,
        UintTy::U16 => 16,
        UintTy::U32 => 32,
        UintTy::Usize | UintTy::U64 => 64,
        UintTy::U128 => 128,
    }
}

/// The width of a signed integer type on the hosts in scope (64-bit `isize`).
const fn int_bits(i: IntTy) -> u32 {
    match i {
        IntTy::I8 => 8,
        IntTy::I16 => 16,
        IntTy::I32 => 32,
        IntTy::Isize | IntTy::I64 => 64,
        IntTy::I128 => 128,
    }
}

const fn uint_name(u: UintTy) -> &'static str {
    match u {
        UintTy::Usize => "usize",
        UintTy::U8 => "u8",
        UintTy::U16 => "u16",
        UintTy::U32 => "u32",
        UintTy::U64 => "u64",
        UintTy::U128 => "u128",
    }
}

const fn float_name(f: FloatTy) -> &'static str {
    match f {
        FloatTy::F16 => "f16",
        FloatTy::F32 => "f32",
        FloatTy::F64 => "f64",
        FloatTy::F128 => "f128",
    }
}

#[cfg(test)]
mod tests;
