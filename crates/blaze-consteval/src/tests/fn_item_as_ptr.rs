//! A fn item cast to a raw pointer in a constant (`detect as *mut ()`, memchr's ifunc static:
//! `static FN: AtomicPtr<()> = AtomicPtr::new(detect as *mut ())`). The Reference ("Type cast
//! expressions") allows a function item to a pointer: the reification, then the fn pointer's
//! address. The value is one word whose relocation is the fn's instance.
//!
//! PLANTED BUG this catches: the cast read as a numeric one, refused as
//! `Refusal::PointerAsInt` ("a pointer used as an integer"), which stubbed memchr on x86-64.

use crate::record::DataTarget;

use super::world;

/// Prints `test tests::fn_item_as_ptr::a_fn_item_as_a_raw_pointer_is_its_fn_pointer ... ok`.
#[test]
fn a_fn_item_as_a_raw_pointer_is_its_fn_pointer() {
    let mut w = world();
    let detect = w.plain_fn("detect", &[], "()", "{}");
    w.konst("P", "*mut ()", "detect as *mut ()");
    w.build();
    let r = w.eval("P").unwrap_or_else(|e| panic!("`P`: {:?}", e.refusal));
    bstd::test::assert_eq!(r.data.allocs.len(), 1, "one word, the pointer");
    bstd::test::assert_eq!(r.data.allocs[0].bytes.len(), 8, "a thin pointer");
    bstd::test::assert_eq!(r.data.allocs[0].relocs.len(), 1, "its one relocation");
    assert!(matches!(r.data.allocs[0].relocs[0].target, DataTarget::Fn(_)), "the target is a fn instance");
    assert!(matches!(&r.fns[..], [f] if f.instance.item == detect), "the instance is `detect`");
}
