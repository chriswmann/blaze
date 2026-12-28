//! The printer of `type_name` (type_name.rs), against the forms the pinned core's any.rs
//! documents ("Returns the name of a type as a string slice") and the module doc lists.

use blaze_typeck::{FnPtrHeader, IntTy, ItemKey, List, Mutbl, Name, PNode, PTy, PTys, PortableTys, UintTy};

use super::{TypeNameError, TypeNames, printed_args, type_name_text};

const OPTION: ItemKey = ItemKey(0x11);
const DEBUG: ItemKey = ItemKey(0x22);
const SEND: ItemKey = ItemKey(0x33);
const MAIN: ItemKey = ItemKey(0x44);
const UNNAMED: ItemKey = ItemKey(0x55);
const ITERATOR: ItemKey = ItemKey(0x66);
const ITEM: Name = Name(0x77);
const FN: ItemKey = ItemKey(0x88);
const VEC: ItemKey = ItemKey(0x99);

struct Paths;

impl TypeNames for Paths {
    /// `VEC`'s second argument is left out; its head is not made when it has three.
    fn args_printed(&self, item: ItemKey, args: &[PTy], _: PTys<'_>) -> Option<usize> {
        match (item, args.len()) {
            (VEC, 3) => None,
            (VEC, _) => Some(1),
            (_, n) => Some(n),
        }
    }

    fn is_fn_trait(&self, trait_: ItemKey) -> bool {
        trait_ == FN
    }

    fn item_path(&self, item: ItemKey, out: &mut dyn FnMut(&str)) -> bool {
        let p = match item {
            OPTION => "core::option::Option",
            DEBUG => "core::fmt::Debug",
            SEND => "core::marker::Send",
            MAIN => "app::main",
            FN => "core::ops::function::Fn",
            VEC => "alloc::vec::Vec",
            ITERATOR => "core::iter::traits::iterator::Iterator",
            _ => return false,
        };
        out(p);
        true
    }

    fn assoc_name(&self, trait_: ItemKey, name: Name, out: &mut dyn FnMut(&str)) -> bool {
        if (trait_, name) == (ITERATOR, ITEM) {
            out("Item");
            return true;
        }
        false
    }
}

/// Each line: the ground type built, then the text it prints. Expected:
/// `(u8, [u16; 2])`, `core::option::Option<i32>`, `&str`, `&mut [u8]`, `*const ()`, `(u8,)`,
/// `fn(u8) -> u8`, `unsafe extern "C" fn()`, `dyn core::fmt::Debug + core::marker::Send`,
/// `dyn core::iter::traits::iterator::Iterator<Item = u8>`, `app::main::{{closure}}`, `!`,
/// `[i8; 3]`; an item with no path refused naming it.
#[test]
fn type_names_print_full_paths_and_arguments() {
    let heap = blaze_own::testing::heap();
    let alloc = heap.alloc();
    let mut g = PortableTys::new_in(alloc);
    let mut t = |n: PNode| g.intern(n).unwrap();
    let u8_ = t(PNode::Uint(UintTy::U8));
    let u16_ = t(PNode::Uint(UintTy::U16));
    let i8_ = t(PNode::Int(IntTy::I8));
    let i32_ = t(PNode::Int(IntTy::I32));
    let str_ = t(PNode::Str);
    let never = t(PNode::Never);
    let _ = &mut t;
    let two = g.usize_value(2).unwrap();
    let three = g.usize_value(3).unwrap();
    let arr = g.intern(PNode::Array(u16_, two)).unwrap();
    let pair_l = g.intern_list(&[u8_, arr]).unwrap();
    let pair = g.intern(PNode::Tuple(pair_l)).unwrap();
    let i32_l = g.intern_list(&[i32_]).unwrap();
    let option = g.intern(PNode::Adt(OPTION, i32_l)).unwrap();
    let ref_str = g.intern(PNode::Ref(Mutbl::Not, str_)).unwrap();
    let slice = g.intern(PNode::Slice(u8_)).unwrap();
    let mut_slice = g.intern(PNode::Ref(Mutbl::Mut, slice)).unwrap();
    let unit = g.intern(PNode::Tuple(List::EMPTY)).unwrap();
    let ptr_unit = g.intern(PNode::Ptr(Mutbl::Not, unit)).unwrap();
    let one_l = g.intern_list(&[u8_]).unwrap();
    let one = g.intern(PNode::Tuple(one_l)).unwrap();
    let f_l = g.intern_list(&[u8_, u8_]).unwrap();
    let fn_ptr = g.intern(PNode::FnPtr(f_l, FnPtrHeader::RUST)).unwrap();
    let unit_l = g.intern_list(&[unit]).unwrap();
    let c_unsafe = FnPtrHeader::from_bits(0x81).unwrap();
    let c_fn = g.intern(PNode::FnPtr(unit_l, c_unsafe)).unwrap();
    let debug = g.intern(PNode::ExTrait(DEBUG, List::EMPTY)).unwrap();
    let send = g.intern(PNode::ExAuto(SEND)).unwrap();
    let dyn_debug = g.dynamic(&[debug, send]).unwrap();
    let iter = g.intern(PNode::ExTrait(ITERATOR, List::EMPTY)).unwrap();
    let item = g.intern(PNode::ExProj { trait_: ITERATOR, name: ITEM, args: List::EMPTY, term: u8_ }).unwrap();
    let dyn_iter = g.dynamic(&[iter, item]).unwrap();
    let closure = g.intern(PNode::Closure { owner: MAIN, ordinal: 0, args: List::EMPTY }).unwrap();
    let arr3 = g.intern(PNode::Array(i8_, three)).unwrap();
    let unnamed = g.intern(PNode::Adt(UNNAMED, List::EMPTY)).unwrap();
    let cases = [
        (pair, "(u8, [u16; 2])"),
        (option, "core::option::Option<i32>"),
        (ref_str, "&str"),
        (mut_slice, "&mut [u8]"),
        (ptr_unit, "*const ()"),
        (one, "(u8,)"),
        (fn_ptr, "fn(u8) -> u8"),
        (c_fn, "unsafe extern \"C\" fn()"),
        (dyn_debug, "dyn core::fmt::Debug + core::marker::Send"),
        (dyn_iter, "dyn core::iter::traits::iterator::Iterator<Item = u8>"),
        (closure, "app::main::{{closure}}"),
        (never, "!"),
        (arr3, "[i8; 3]"),
    ];
    let view = g.view();
    for (ty, want) in cases {
        let got = type_name_text(view, ty, &Paths, alloc).unwrap();
        assert_eq!(got.as_str(), want);
    }
    assert_eq!(type_name_text(view, unnamed, &Paths, alloc).unwrap_err(), TypeNameError::NoPath { item: UNNAMED });
    let vec_l = g.intern_list(&[u8_, u16_]).unwrap();
    let vec = g.intern(PNode::Adt(VEC, vec_l)).unwrap();
    let unmade_l = g.intern_list(&[u8_, u16_, u8_]).unwrap();
    let unmade = g.intern(PNode::Adt(VEC, unmade_l)).unwrap();
    let inputs = g.intern_list(&[one]).unwrap();
    let fn_ = g.intern(PNode::ExTrait(FN, inputs)).unwrap();
    let returns = g.intern(PNode::ExProj { trait_: FN, name: ITEM, args: inputs, term: u16_ }).unwrap();
    let returns_unit = g.intern(PNode::ExProj { trait_: FN, name: ITEM, args: inputs, term: unit }).unwrap();
    let dyn_fn = g.dynamic(&[fn_, returns, send]).unwrap();
    let dyn_fn_unit = g.dynamic(&[fn_, returns_unit]).unwrap();
    let view = g.view();
    for (ty, want) in [
        (vec, "alloc::vec::Vec<u8>"),
        (dyn_fn, "dyn core::ops::function::Fn(u8) -> u16 + core::marker::Send"),
        (dyn_fn_unit, "dyn core::ops::function::Fn(u8)"),
    ] {
        assert_eq!(type_name_text(view, ty, &Paths, alloc).unwrap().as_str(), want);
    }
    assert_eq!(type_name_text(view, unmade, &Paths, alloc).unwrap_err(), TypeNameError::NoHead { item: VEC });
    println!("type names: 16 printed, 2 refused");
}

/// `struct S<T, U = Option<T>, V = u8>`: arguments at the end equal to their defaults are left
/// out, the default read at the arguments before it; one that differs keeps those before it, and
/// a default naming a trait's `Self` is no argument.
#[test]
fn arguments_equal_to_their_defaults_are_left_out() {
    let heap = blaze_own::testing::heap();
    let alloc = heap.alloc();
    // The defaults' table and the ground one number their types differently.
    let mut from = PortableTys::new_in(alloc);
    let param = from.intern(PNode::Param(0)).unwrap();
    let param_l = from.intern_list(&[param]).unwrap();
    let option_t = from.intern(PNode::Adt(OPTION, param_l)).unwrap();
    let byte = from.intern(PNode::Uint(UintTy::U8)).unwrap();
    let defaults = [None, Some(option_t), Some(byte)];
    let mut g = PortableTys::new_in(alloc);
    let u8_ = g.intern(PNode::Uint(UintTy::U8)).unwrap();
    let i32_ = g.intern(PNode::Int(IntTy::I32)).unwrap();
    let l = g.intern_list(&[i32_]).unwrap();
    let option_i32 = g.intern(PNode::Adt(OPTION, l)).unwrap();
    let l = g.intern_list(&[u8_]).unwrap();
    let option_u8 = g.intern(PNode::Adt(OPTION, l)).unwrap();
    let n = |args: &[PTy]| printed_args(&defaults, from.view(), 0, args, g.view(), alloc);
    assert_eq!(n(&[i32_, option_i32, u8_]), 1);
    assert_eq!(n(&[i32_, option_u8, u8_]), 2);
    assert_eq!(n(&[i32_, option_i32, i32_]), 3);
    assert_eq!(n(&[u8_, option_u8, u8_]), 1);
    let self_ = [Some(param)];
    assert_eq!(printed_args(&self_, from.view(), 1, &[u8_], g.view(), alloc), 1);
}

/// Pattern types as the pinned nightly's `type_name` gives them (blaze-text tests.rs
/// `debug_form_reads_a_pattern_type_by_its_name` holds the first three to it); blaze-text reads the
/// base from the name.
#[test]
fn a_pattern_type_is_named_by_its_base_and_ranges() {
    let heap = blaze_own::testing::heap();
    let alloc = heap.alloc();
    let mut g = PortableTys::new_in(alloc);
    let u32_ = g.intern(PNode::Uint(UintTy::U32)).unwrap();
    let i8_ = g.intern(PNode::Int(IntTy::I8)).unwrap();
    let char_ = g.intern(PNode::Char).unwrap();
    let usize_ = g.intern(PNode::Uint(UintTy::Usize)).unwrap();
    let ptr = g.intern(PNode::Ptr(blaze_typeck::Mutbl::Not, u32_)).unwrap();
    let nanos = g.pattern(u32_, u32_, 32, &[(0, 999_999_999)]).unwrap();
    let small = g.pattern(i8_, i8_, 8, &[(0xfb, 5)]).unwrap();
    let nonzero = g.pattern(u32_, u32_, 32, &[(1, u128::from(u32::MAX))]).unwrap();
    // Every `i8` but 0 is one range that wraps past the maximum.
    let nonzero_i8 = g.pattern(i8_, i8_, 8, &[(1, 0xff)]).unwrap();
    let two = g.pattern(u32_, u32_, 32, &[(1, 2), (5, 9)]).unwrap();
    let from_a = g.pattern(char_, char_, 32, &[(0x61, 0x10_ffff)]).unwrap();
    let nonnull = g.pattern(ptr, usize_, 64, &[(1, u128::from(u64::MAX))]).unwrap();
    for (ty, want) in [
        (nanos, "pattern_type!(u32 is 0..=999999999)"),
        (small, "pattern_type!(i8 is -5..=5)"),
        (nonzero, "pattern_type!(u32 is 1..)"),
        (nonzero_i8, "pattern_type!(i8 is -128..=-1 | 1..)"),
        (two, "pattern_type!(u32 is 1..=2 | 5..=9)"),
        (from_a, "pattern_type!(char is 'a'..)"),
        (nonnull, "pattern_type!(*const u32 is !null)"),
    ] {
        assert_eq!(type_name_text(g.view(), ty, &Paths, alloc).unwrap().as_str(), want);
    }
}
