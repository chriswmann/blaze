//! What a use of a type or of a member owes, and what it decides.
//!
//! - A struct literal and a tuple struct's constructor owe the type's where-clauses, which
//!   also give a closure written for a field its signature (arrayvec's `ScopeExitGuard<T, Data,
//!   F> where F: FnMut(&Data, &mut T)`).
//! - A path to an inherent item the body may not name is E0624 when nothing visible has the
//!   name, and a trait's item of the name else (toml's use of toml_edit's `de::Error::custom`).
//! - An array pointer cast's pointee is the array's element (signal-hook's `&[] as *const _`).
//!
//! ```text
//! trait Show {}   impl Show for u8 {}
//! struct S<T: Show> { t: T }     struct P<T: Show>(T);
//! impl W { fn make() -> u8 }     // hidden from the body
//! trait Make { fn make() -> u16; }   impl Make for W { .. }
//! ```

use std::vec::Vec;

use super::check_body;
use crate::body::{Expr, IntSuffix};
use crate::fixture::{Bb, Fx};
use crate::ids::{ItemKey, LangItem, Mutbl, UintTy};
use crate::infer::InferPlant;
use crate::machine::Plant;
use crate::portable::PNode;
use crate::world::Def;

fn world() -> (Fx, ItemKey) {
    let mut fx = Fx::new();
    let sized = fx.tr("Sized", 1, Vec::new(), &[]);
    fx.lang(LangItem::Sized, sized);
    let (p0, u8_) = (fx.param(0), fx.u8());
    let show = fx.tr("Show", 1, Vec::new(), &[]);
    fx.imp("impl Show for u8", 0, u8_, Some((show, &[])), &[], Vec::new());
    let t_show = fx.bound(show, &[p0]);
    let s = fx.strukt("S", 1, &[("t", p0)]);
    fx.set_adt_clauses(s, Vec::from([t_show]));
    let p = fx.tuple_strukt("P", 1, &[p0]);
    fx.set_adt_clauses(p, Vec::from([t_show]));
    fx.use_path("P", Def::Ctor { adt: p, variant: 0, kind: crate::world::CtorKind::Tuple });
    let unit = fx.unit();
    let main = fx.func("main", 0, &[], unit, Vec::new());
    (fx, main)
}

fn codes(fx: &Fx, b: &Bb, owner: ItemKey, root: crate::ids::ExprId) -> Vec<&'static str> {
    check_body(fx, b, owner, root, Plant::None, InferPlant::None).diags.iter().map(|d| d.code.code()).collect()
}

#[test]
fn a_literal_and_a_constructor_owe_the_types_clauses() {
    let (mut fx, main) = world();
    fx.finish();
    for (suffix, want) in [(UintTy::U8, &[][..]), (UintTy::U16, &["E0277"][..])] {
        for literal in [true, false] {
            let mut b = Bb::new();
            let v = b.int(Some(IntSuffix::Uint(suffix)));
            let made = if literal {
                b.struct_lit(&["S"], &[("t", v)], None)
            } else {
                let ctor = b.path(&["P"]);
                b.call(ctor, &[v])
            };
            let stmt = b.semi(made);
            let root = b.block(&[stmt], None);
            assert_eq!(codes(&fx, &b, main, root), want, "{suffix:?}, literal {literal}");
        }
    }
}

#[test]
fn a_path_to_a_hidden_inherent_item_takes_a_visible_traits() {
    for with_trait in [false, true] {
        let (mut fx, main) = world();
        let (p0, u8_, u16_) = (fx.param(0), fx.u8(), fx.u16());
        let _ = p0;
        let w = fx.strukt("W", 0, &[]);
        let w_t = fx.adt(w, &[]);
        let own = fx.imp("impl W", 0, w_t, None, &[], Vec::new());
        fx.impl_fn(own, "make", false, &[], u8_);
        fx.hide_member(own, "make");
        if with_trait {
            let make = fx.tr("Make", 1, Vec::new(), &[]);
            fx.trait_fn(make, "make", false, &[], u16_);
            fx.use_trait(make);
            let i = fx.imp("impl Make for W", 0, w_t, Some((make, &[])), &[], Vec::new());
            fx.impl_fn(i, "make", false, &[], u16_);
        }
        fx.finish();
        let mut b = Bb::new();
        let f = b.path(&["W", "make"]);
        let call = b.call(f, &[]);
        let x = b.bind("x");
        let u16_ = b.ty(PNode::Uint(UintTy::U16));
        let stmt = b.let_(x, Some(u16_), call);
        let root = b.block(&[stmt], None);
        assert_eq!(codes(&fx, &b, main, root), if with_trait { &[][..] } else { &["E0624"][..] }, "with the trait: {with_trait}");
    }
}

#[test]
fn an_array_pointer_casts_pointee_is_the_element() {
    let (mut fx, main) = world();
    fx.finish();
    let (const_u8, const_u16, mut_u8) = ((Mutbl::Not, UintTy::U8), (Mutbl::Not, UintTy::U16), (Mutbl::Mut, UintTy::U8));
    // `None`: an empty array, whose element only the cast decides.
    for (elem, to, want) in [(Some(UintTy::U8), const_u8, &[][..]), (None, const_u8, &[]), (Some(UintTy::U8), const_u16, &["E0606"]), (Some(UintTy::U8), mut_u8, &["E0606"])] {
        let mut b = Bb::new();
        let elems: Vec<_> = elem.into_iter().map(|s| b.int(Some(IntSuffix::Uint(s)))).collect();
        let array = b.array(&elems);
        let operand = b.borrow(Mutbl::Not, array);
        let pointee = b.ty(PNode::Uint(to.1));
        let ty = b.ty(PNode::Ptr(to.0, pointee));
        let cast = b.e(Expr::Cast { operand, ty });
        let stmt = b.semi(cast);
        let root = b.block(&[stmt], None);
        assert_eq!(codes(&fx, &b, main, root), want, "{elem:?} to {to:?}");
    }
}
