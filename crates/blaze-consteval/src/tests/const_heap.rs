//! The compile-time heap (`core::intrinsics::{const_allocate, const_deallocate,
//! const_make_global}`, feature `const_heap`): blaze-text's `{:?}` of a struct keeps its fields'
//! names in such a block.

use blaze_typeck::{Mutbl, PNode};

use super::{eval_int, world};
use crate::{Intrinsic, Refusal};

fn world_heap() -> crate::fixture::World {
    let mut w = world();
    let byte = w.fx.u8();
    let size = w.fx.usize();
    let unit = w.fx.unit();
    let (write, read) = (w.fx.ty(PNode::Ptr(Mutbl::Mut, byte)), w.fx.ty(PNode::Ptr(Mutbl::Not, byte)));
    w.intrinsic("const_allocate", 0, &[size, size], write, Intrinsic::ConstAllocate);
    w.intrinsic("const_deallocate", 0, &[write, size, size], unit, Intrinsic::ConstDeallocate);
    w.intrinsic("const_make_global", 0, &[write], read, Intrinsic::ConstMakeGlobal);
    w
}

/// A block written and read, freed, and kept past the constant that made it.
#[test]
fn a_block_is_written_freed_and_kept() {
    let mut w = world_heap();
    w.konst("READ", "u32", "unsafe { let p = const_allocate(8, 4) as *mut u32; *p = 41; let v = *p; const_deallocate(p as *mut u8, 8, 4); v + 1 }");
    w.konst("KEPT", "&u32", "unsafe { let p = const_allocate(4, 4) as *mut u32; *p = 7; &*(const_make_global(p as *mut u8) as *const u32) }");
    w.konst("OF_KEPT", "u32", "*KEPT");
    // Freed in another constant than its own: nothing happens.
    w.konst("OTHER", "u32", "unsafe { const_deallocate(KEPT as *const u32 as *mut u8, 4, 4); *KEPT }");
    w.build();
    assert_eq!(eval_int(&mut w, "READ"), Ok(42));
    assert_eq!(eval_int(&mut w, "OF_KEPT"), Ok(7));
    assert_eq!(eval_int(&mut w, "OTHER"), Ok(7));
}

/// A promoted `&[..]` written into a block inside a loop outlives the loop, itself a statement whose
/// temporaries end with it. Without `Op::Keep` both reads are of a dangling pointer.
#[test]
fn a_promoted_borrow_kept_in_a_block_outlives_its_statement() {
    let mut w = world_heap();
    w.const_fn("five", &[], "&u32", "{ return &5; }");
    w.konst(
        "ROWS",
        "u32",
        "unsafe { let at = const_allocate(16, 8) as *mut &u32; let mut i = 0usize; \
         while i < 2 { let row = five(); *(at as *mut [&u32; 2]) = [row, &6]; i += 1; } \
         let rows = *(at as *const [&u32; 2]); *rows[0] + *rows[1] }",
    );
    w.build();
    assert_eq!(eval_int(&mut w, "ROWS"), Ok(11));
}

/// Each misuse rustc refuses is refused.
#[test]
fn a_misused_block_is_refused() {
    let mut w = world_heap();
    w.konst("LEAKED", "&u32", "unsafe { let p = const_allocate(4, 4) as *mut u32; *p = 7; &*p }");
    w.konst("TWICE", "u32", "unsafe { let p = const_allocate(4, 4); const_make_global(p); const_make_global(p); 1 }");
    w.konst("WRITTEN", "u32", "unsafe { let p = const_allocate(4, 4); const_make_global(p); *p = 1; 1 }");
    w.konst("SIZE", "u32", "unsafe { let p = const_allocate(4, 4); const_deallocate(p, 8, 4); 1 }");
    w.konst("AFTER", "u8", "unsafe { let p = const_allocate(4, 4); *p = 1; const_deallocate(p, 4, 4); *p }");
    w.konst("ALIGN", "u32", "unsafe { const_allocate(4, 3); 1 }");
    w.konst("LOCAL", "u32", "{ let mut x = 1u8; unsafe { const_make_global(&raw mut x) }; 1 }");
    w.build();
    for name in ["LEAKED", "TWICE", "SIZE", "ALIGN", "LOCAL"] {
        let refusal = w.eval(name).expect_err(name).refusal;
        assert!(matches!(refusal, Refusal::ConstHeap { .. }), "{name}: {refusal:?}");
    }
    assert_eq!(w.eval("WRITTEN").expect_err("WRITTEN").refusal, Refusal::WriteToImmutable);
    assert_eq!(w.eval("AFTER").expect_err("AFTER").refusal, Refusal::Dangling);
}
