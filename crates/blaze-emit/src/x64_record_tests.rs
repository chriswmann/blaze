//! The x86-64 code record (docs/v2/plan/design/x86-64.md, step 2): Sota's x86-64 selector's
//! machine code becomes a record that names x86-64, with each site at its 32-bit displacement.
//! These tests read the record only (no code runs), so they hold on every host.

use blaze_own::Alloc;

/// The tests' allocator (blaze-own's testing heap).
type A = Alloc<'static>;

fn heap() -> A {
    blaze_own::testing::heap().alloc()
}

use blaze_code::record::{Site, SiteKind, Symbol};
use blaze_lir::{
    Builder, Flags, Full, Op, Ty,
    builder::{MemAttrs, Param, Variadic},
    func::{BlockKind, Conv, Func, RefKind},
};
use blaze_tier::{Arch, Machine, Os};

use crate::tests::caller_of;
use crate::{Named, Names, Outside, RoutinePlaces, SotaRecordAbiOpts, emit_sota_record_for_machine_with_abi};

/// Every reference named by its place, as the record's targets are.
struct ByPlace;

impl Names for ByPlace {
    fn name(&self, of: Outside) -> Option<Named<'_>> {
        Some(Named::Symbol(Symbol::of_name(&format!("{of:?}"))))
    }

    fn routines(&self) -> RoutinePlaces {
        RoutinePlaces::NONE
    }
}

/// The x86-64 Linux base machine (`run_parent::machine`'s on that host).
const X86_64_LINUX: Machine = Machine { arch: Arch::X86_64, os: Os::Linux, features: 0 };

/// `f() -> i64 = *(data row of 8 bytes)`: one address of the record's own relro part.
fn reads_its_row() -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let row = b.data(&[7, 0, 0, 0, 0, 0, 0, 0], 3, &[]);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let at = b.data_addr(row);
    let value = b.load(Ty::I64, Flags::NONE, at, 0, MemAttrs::aligned(3));
    b.ret(&[value]);
    b.finish_checked().expect("builds")
}

fn record_of<B: core::alloc::Allocator>(func: &Func<B>) -> blaze_code::record::CodeRecord<'static> {
    made_of(func).0
}

fn made_of<B: core::alloc::Allocator>(func: &Func<B>) -> (blaze_code::record::CodeRecord<'static>, u32) {
    let alloc = blaze_own::testing::heap().alloc();
    let verified = blaze_lir::verify(func.view()).expect("the test's function is LIR");
    let (record, insts, _, _) = emit_sota_record_for_machine_with_abi(verified, &ByPlace, &RoutinePlaces::NONE, SotaRecordAbiOpts::for_machine(X86_64_LINUX), &[], alloc)
        .unwrap_or_else(|e| panic!("x86-64 emits a record: {e}"));
    (record, insts)
}

/// The sealed, encoded record passes `no_address_word` with every site counted: each site is the
/// displacement of the instruction its kind is. Control: a load site moved one byte off its
/// displacement is refused, naming the form it expected.
#[test]
fn x64_sites_are_at_their_instruction_forms() {
    for (record, insts) in [made_of(&caller_of(Ty::I32).0), made_of(&reads_its_row())] {
        let sites = record.sites.len();
        let alloc = blaze_own::testing::heap().alloc();
        let mut encoded = blaze_own::Vec::new_in(alloc);
        record.seal().expect("seals").encode(&mut encoded);
        let view = blaze_code::record::CodeView::read(&encoded).expect("reads back");
        assert!(matches!(crate::no_address_word(&view, insts), Ok(n) if n == sites), "every site is counted");
    }
    let (mut record, insts) = made_of(&reads_its_row());
    let row = record.sites.iter_mut().find(|s| s.kind == SiteKind::Relro).expect("a relro site");
    row.at += 1;
    let alloc = blaze_own::testing::heap().alloc();
    let mut encoded = blaze_own::Vec::new_in(alloc);
    record.seal().expect("seals").encode(&mut encoded);
    let view = blaze_code::record::CodeView::read(&encoded).expect("reads back");
    assert!(matches!(crate::no_address_word(&view, insts), Err(crate::AddressWord::SiteForm { what: "lea r64, [rip+disp32]", .. })));
}

/// A call through the callee's word: one `Call` site whose `at` is the displacement of
/// `call [rip+disp32]` (`FF 15` just before it), and the record names x86-64.
#[test]
fn a_call_is_a_call_site_at_its_displacement() {
    let (func, ()) = caller_of(Ty::I32);
    let record = record_of(&func);
    assert!(record.arch == Arch::X86_64, "the record names x86-64");
    let mut calls = record.sites.iter().filter(|s| s.kind == SiteKind::Call);
    let (call, more) = (calls.next(), calls.next());
    assert!(call.is_some() && more.is_none(), "one call, through its word: {:?}", record.sites);
    let at = call.expect("one call").at as usize;
    bstd::test::assert_eq!(&record.code[at - 2..at], &[0xFF, 0x15], "the site is the displacement of `call [rip+disp32]`");
    assert!(record.sites.iter().all(|s| s.kind != SiteKind::Relro), "no data row is addressed");
}

/// The address of the record's own row: one `Relro` site, its addend the row's byte in the relro
/// part, its `at` the displacement of `lea r, [rip+disp32]` (`8D` with ModRM `rm = 101`).
#[test]
fn a_row_address_is_a_relro_site() {
    let record = record_of(&reads_its_row());
    let mut rows = record.sites.iter().filter(|s| s.kind == SiteKind::Relro);
    let (row, more) = (rows.next(), rows.next());
    assert!(row.is_some() && more.is_none(), "one row address: {:?}", record.sites);
    let site = row.expect("one row address");
    let at = site.at as usize;
    bstd::test::assert_eq!(record.code[at - 2], 0x8D, "`lea` before the ModRM byte");
    bstd::test::assert_eq!(record.code[at - 1] & 0b1100_0111, 0b0000_0101, "ModRM `mod = 00, rm = 101`: RIP-relative");
    bstd::test::assert_eq!(&record.relro[site.addend as usize..site.addend as usize + 8], &[7, 0, 0, 0, 0, 0, 0, 0], "the addend is the row's byte");
}
