//! Struct patterns over a struct whose last field is unsized (walk/matches.rs `part_at`,
//! walk/unsized_tail.rs `unsized_part`): such a place is held as the memory of the wide pointer
//! that reached it, so a pattern reaches its fields through that pointer's address, and binds
//! its tail as a wide pointer of its own.

use super::*;

/// The Reference, "Binding modes": a non-reference pattern matched against a reference
/// dereferences it and binds by `ref`; "Dynamically Sized Types": a struct whose last field is
/// unsized is itself unsized, reached only through a wide pointer whose second word is the
/// tail's length. core's `#[derive(PartialEq)]` on `CStr { inner: [c_char] }` is this form
/// (`let CStr { inner: a } = self;`), and std's `Command` Debug compares two `CStr`s.
/// ```text
/// #[repr(C)] struct P { a: u16, b: [u8] }
/// fn main() -> usize {
///     let buf = [7u16, 0x0302, 0x0504, 0, 0, 0, 0, 0, 0, 0, 0, 0]; // 07 00 02 03 04 05 00 ..
///     let q: *const u8 = transmute(&buf);
///     let p: &P = transmute((q, 4usize));      // a = 7, b = [2, 3, 4, 5]
///     let P { a, b } = p;                       // default binding mode: a: &u16, b: &[u8]
///     let t: (*const u8, usize) = transmute(b);
///     let &P { ref c, .. } = p;                 // a reference pattern, then `ref`
///     let u: (*const u8, usize) = transmute(c);
///     *a as usize + t.1 * 100 + *t.0 as usize * 10_000 + u.1 * 100_000 + *u.0 as usize * 10_000_000
/// }
/// ```
/// 7 + 400 + 20_000 + 400_000 + 20_000_000 = 20_420_407. The cause removed (the reference
/// followed to a thin address, and the tail read as a wide pointer stored at the struct's own
/// bytes: `deref_at` and the by-ref bind testing `Slice | Str` alone) reads `b`'s two words
/// from the body's bytes `02 03 04 05 00 ..`: a length of 0 and an address that is not one;
/// the evaluator stops there ("an access less aligned than it says", the words at offset 2).
#[test]
fn struct_patterns_over_an_unsized_tail_struct_reach_its_fields_through_the_wide_pointer() {
    const P: ItemKey = ItemKey(40);
    let u16_ = PNode::Uint(UintTy::U16);
    let mut w = TestWorld::new();
    w.func(1, "main", &[], USIZE);
    w.generic_func(6, "transmute", 2, &[PNode::Param(0)], PNode::Param(1));
    w.intrinsics.push((ItemKey(6), Intrinsic::Table(crate::intrinsics::Which::Transmute)));
    let u8_w = w.ty(U8);
    w.strukt(40, "P", &[("a", u16_), ("b", PNode::Slice(u8_w))]);
    w.reprs.push((P, ReprAttrs { c: true, ..ReprAttrs::RUST }));

    let mut b = BodyBuf::new();
    let u8_ty = b.types.intern(U8).expect("a type interns");
    let usize_ty = b.types.intern(USIZE).expect("a type interns");
    let p_u8 = b.types.intern(PNode::Ptr(Mutbl::Not, u8_ty)).expect("a type interns");
    let p_ty = b.types.intern(PNode::Adt(P, List::EMPTY)).expect("a type interns");
    let ref_p = b.types.intern(PNode::Ref(Mutbl::Not, p_ty)).expect("a type interns");
    let l = b.types.intern_list(&[p_u8, usize_ty]).expect("a list interns");
    let pair = b.types.intern(PNode::Tuple(l)).expect("a type interns");
    let su16 = Some(IntSuffix::Uint(UintTy::U16));
    let mut stmts: Vec<Stmt, Global> = Vec::new_in(Global);

    // let buf = [7u16, 0x0302, 0x0504, 0, ..];
    let buf = b.bind("buf");
    let mut elems: Vec<ExprId, Global> = Vec::new_in(Global);
    for v in [7u128, 0x0302, 0x0504, 0, 0, 0, 0, 0, 0, 0, 0, 0] {
        elems.push(b.int(v, su16));
    }
    let arr = b.array(&elems);
    stmts.push(Stmt::Let { pat: buf, ty: None, init: Some(arr), else_: None });
    // let q: *const u8 = transmute(&buf);
    let q = b.bind("q");
    let buf_e = b.local(buf);
    let ref_buf = b.e(Expr::Ref { mutbl: Mutbl::Not, operand: buf_e });
    let q_init = b.call("transmute", &[ref_buf]);
    stmts.push(Stmt::Let { pat: q, ty: Some(p_u8), init: Some(q_init), else_: None });
    // let p: &P = transmute((q, 4usize));
    let p = b.bind("p");
    let q_e = b.local(q);
    let four = b.int(4, Some(IntSuffix::Uint(UintTy::Usize)));
    let qn = b.tuple(&[q_e, four]);
    let p_init = b.call("transmute", &[qn]);
    stmts.push(Stmt::Let { pat: p, ty: Some(ref_p), init: Some(p_init), else_: None });

    // let P { a, b } = p;
    // Plain bindings (`b.bind` is `mut`, which the 2024 edition refuses under `ref` default mode).
    let a = b.pat(Pat::Bind { ann: BindAnn { by_ref: None, mutable: false }, name: Name::of("a"), sub: None, ty: None });
    let bb = b.pat(Pat::Bind { ann: BindAnn { by_ref: None, mutable: false }, name: Name::of("b"), sub: None, ty: None });
    let fstart = b.field_pats.len() as u32;
    b.field_pats.push(FieldPat { name: Name::of("a"), pat: a });
    b.field_pats.push(FieldPat { name: Name::of("b"), pat: bb });
    let path = b.path("P");
    let ab_pat = b.pat(Pat::Struct { path, fields: List { start: fstart, len: 2 }, rest: false });
    let p_e = b.local(p);
    stmts.push(Stmt::Let { pat: ab_pat, ty: None, init: Some(p_e), else_: None });
    // let t: (*const u8, usize) = transmute(b);
    let t = b.bind("t");
    let b_e = b.local(bb);
    let t_init = b.call("transmute", &[b_e]);
    stmts.push(Stmt::Let { pat: t, ty: Some(pair), init: Some(t_init), else_: None });

    // let &P { ref c, .. } = p;
    let c = b.pat(Pat::Bind { ann: BindAnn { by_ref: Some(Mutbl::Not), mutable: false }, name: Name::of("c"), sub: None, ty: None });
    let fstart = b.field_pats.len() as u32;
    b.field_pats.push(FieldPat { name: Name::of("b"), pat: c });
    let path = b.path("P");
    let c_struct = b.pat(Pat::Struct { path, fields: List { start: fstart, len: 1 }, rest: true });
    let c_pat = b.pat(Pat::Ref { mutbl: Mutbl::Not, inner: c_struct });
    let p_e = b.local(p);
    stmts.push(Stmt::Let { pat: c_pat, ty: None, init: Some(p_e), else_: None });
    // let u: (*const u8, usize) = transmute(c);
    let u = b.bind("u");
    let c_e = b.local(c);
    let u_init = b.call("transmute", &[c_e]);
    stmts.push(Stmt::Let { pat: u, ty: Some(pair), init: Some(u_init), else_: None });

    // *a as usize + t.1 * 100 + *t.0 as usize * 10_000 + u.1 * 100_000 + *u.0 as usize * 10_000_000
    let a_e = b.local(a);
    let star_a = b.e(Expr::Unary { op: blaze_typeck::UnOp::Deref, operand: a_e });
    let mut sum = b.e(Expr::Cast { operand: star_a, ty: usize_ty });
    for (wide, scale) in [(t, 100u128), (u, 100_000)] {
        let wide_e = b.local(wide);
        let len = b.tfield(wide_e, 1);
        let k = b.int(scale, None);
        let term = b.bin(BinOp::Mul, len, k);
        sum = b.bin(BinOp::Add, sum, term);
        let wide_e = b.local(wide);
        let data = b.tfield(wide_e, 0);
        let first = b.e(Expr::Unary { op: blaze_typeck::UnOp::Deref, operand: data });
        let first = b.e(Expr::Cast { operand: first, ty: usize_ty });
        let k = b.int(scale * 100, None);
        let term = b.bin(BinOp::Mul, first, k);
        sum = b.bin(BinOp::Add, sum, term);
    }
    let root = b.block(&stmts, Some(sum));
    let built = build(&w, &b, root).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(one(&built, &[]), 20_420_407, "{}", blaze_lir::print(built.func.view()));
    #[cfg(target_arch = "x86_64")]
    assert_eq!(run_x64_alone(&built), 20_420_407);
}
