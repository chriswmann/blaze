//! A build script compiled to an executable of the host (D235): the self-compile's records
//! (`wasm64_compile::compile_unit_in` for [`SelfTarget::Host`]) walked from the script's `main`
//! through the Sota tier into code records, which blaze-export writes as one ELF.
//!
//! The walk is the release export's (`engine_export::export_program`) without its store, its
//! LTO and its engine: every instance is made here (no code key: a self-compile holds no
//! BodyCheck record, so each row is [`Stepped::Unkeyed`]), and the records it makes are kept in
//! memory for the one image. The image is the artefact the module store keys (`bin-sha256`).
//!
//! [`SelfTarget::Host`]: crate::wasm64_compile

use blaze_code::record::{CodeView, Space, Target};
use blaze_export::{Data, Function, Panic, ProgramIn, Tier, TlsRuntime};
use blaze_hash::{FixedState, Set, SetOpts};
use blaze_ids::ContentId;
use blaze_ladder::body_ids::{BodyId, BodyIds, EntryForm, Grant, Read, RowKind, Scratch, Stepped, Walk};
use blaze_ladder::code_records::{Builder, MemoryStore, entry_of, statics};
use blaze_ladder::front2::body_host::BodySources;
use blaze_ladder::front2::source::Records;
use blaze_ladder::run::make_one::{MOST_WALKED, Maker, NamesRecords, SecondCheck};
use blaze_ladder::run::special::{Special, make_special, run_roots};
use blaze_mem::Frame;
use blaze_own::{AVec, Alloc, Erased, Vec};
use blaze_text::{PutDisplay, PutFmtDebug, Writes, text_in};
use blaze_typeck::ItemKey;

use crate::engine_export::{code_touches_tls, entry_of_roots, host_platform, make_unbuilt_stub_record, materialize_positionless, push_datum};

/// The domain of the body key [`Unrecorded`] gives each fn: no record is ever under it.
const UNRECORDED_DOMAIN: &str = "blaze-cli native build script: no BodyCheck record 1";

/// The self-compile's seam to the walk: it holds no BodyCheck record, so every fn has an empty
/// read list and each instance is made unkeyed (body_ids.rs `Unkeyed::NoRecord`), never looked
/// up in a store.
struct Unrecorded;

impl BodyIds for Unrecorded {
    fn body_check(&self, item: ItemKey) -> Option<BodyId<'_>> {
        Some(BodyId { key: ContentId::of(UNRECORDED_DOMAIN, &item.0.to_le_bytes()), reads: &[] })
    }

    fn today(&self, _fact: &[u8; 32]) -> Option<[u8; 32]> {
        None
    }

    fn crate_fact(&self, _item: ItemKey) -> Option<Read> {
        None
    }
}

/// What the executable's native image is made from, by crate (the self-compile's crate order:
/// the script's crate first): each crate's package name, its link table (blaze-ladder
/// native_links.rs form: std's `#[link]`s name `libgcc_s` for unwinding, libc's name libc) and
/// its build script's outputs record, when it has one.
pub(crate) struct CrateLinkTables<'a> {
    pub packages: &'a [&'a str],
    pub tables: &'a [&'a [u8]],
    pub outputs: &'a [Option<&'a [u8]>],
}

/// A [`NativeEmitError`] for stage `$what` (at walk row `$row`) whose cause `$why`, a
/// reference, is written in its `Debug` form, its words in the `Alloc` `$words`. A macro, so
/// each call site coerces its cause to `&dyn Debug` itself (blaze-text's reflected form refuses
/// these error enums at monomorphisation: no discriminant to read).
macro_rules! debugged {
    ($what:expr, $row:expr, $why:expr, $words:expr) => {
        $crate::native_script::NativeEmitError {
            words: blaze_text::text_in($words, |o| blaze_text::PutFmtDebug::put_fmt_debug($crate::native_script::head(o, $what, $row), $why)),
        }
    };
}
pub(crate) use debugged;

/// Why a build script's compile drops an error on purpose ([`bstd::error::ignored`]).
#[derive(Clone, Copy)]
struct KeptAsWords;

impl bstd::error::Why for KeptAsWords {
    fn id(self) -> &'static str {
        "kept-as-words: the compile's refusal holds the error's words, which are returned: the error borrows the compile's frame, and the refusal outlives it"
    }
}

/// `words` of `error`, which ends here: they are what the refusal keeps of it.
pub(crate) fn kept_as_words<E, R>(error: E, words: impl FnOnce(&E) -> R) -> R {
    let kept = words(&error);
    bstd::error::ignored(error, KeptAsWords);
    kept
}

/// The domain of the digest an outputs record is named by in the native image's key.
const OUTPUTS_DOMAIN: &str = "blaze-cli native build script outputs 1";

/// The laid-out native image linking `links`' crates for the host. Linux names its libraries
/// by soname, so no SDK stub is read (`installs` is empty). An image whose C code calls Rust
/// exports is refused by name: a build script's closure that compiles C is not built yet.
fn native_image<'a>(
    links: &CrateLinkTables<'a>,
    platform: blaze_native::Platform,
    producer: &'a blaze_ids::producer::ProducerId<blaze_ids::producer::Whole>,
    bump: blaze_own::Bump<'a>,
    words: Alloc<'static>,
) -> Result<blaze_native::image::Image<'a>, NativeEmitError> {
    use blaze_ladder::native_links::{ProgramCrate, Table, open_table, program_layout};
    let alloc = bump.alloc();
    if links.tables.len() != links.packages.len() || links.outputs.len() != links.packages.len() {
        let counts = text_in(words, |o| head(o, "the native image's inputs disagree", None).int(links.packages.len()).str(" packages, ").int(links.tables.len()).str(" link tables, ").int(links.outputs.len()).str(" outputs"));
        return Err(NativeEmitError { words: counts });
    }
    let mut crates = Vec::with_capacity_in(links.packages.len(), bump);
    for ((&package, &table), &output) in links.packages.iter().zip(links.tables.iter()).zip(links.outputs.iter()) {
        let table = match open_table(table, alloc)
            .map_err(|why| NativeEmitError { words: text_in(words, |o| head(o, "a crate's link table does not open", None).str(package).str(": ").put_fmt_debug(&why)) })?
        {
            Table::Links(table) => table,
            Table::Refused(refused) => {
                return Err(NativeEmitError { words: text_in(words, |o| head(o, "a crate's link table was refused", None).str(package).str(": ").put_display(&refused)) });
            }
        };
        let table = blaze_own::Box::into_bump_ref(blaze_own::Box::new_in(table, bump));
        let outputs = match output {
            None => None,
            Some(bytes) => Some((
                ContentId::of(OUTPUTS_DOMAIN, bytes),
                blaze_build_script::outputs::OutputsRef::open(bytes).map_err(|why| NativeEmitError {
                    words: text_in(words, |o| head(o, "a crate's build-script outputs do not open", None).str(package).str(": ").put_fmt_debug(&why)),
                })?,
            )),
        };
        crates.push(ProgramCrate { package, outputs, links: table });
    }
    let crates: &'a [ProgramCrate<'a>] = crates.into_bump_slice();
    let image = program_layout(crates, &[], platform, producer, FixedState, bump).map_err(|why| debugged!("laying out the build script's native image", None, &why, words))?;
    if !image.words.is_empty() {
        return Err(NativeEmitError::bare("the build script's native image calls Rust exports from C: a build script whose closure links C is not built yet", words));
    }
    Ok(image)
}

/// Why a build script compiled for the host could not be emitted or published (rule 3): the
/// stage that stopped, the walk's row when one row was at fault, and the cause's own words, as
/// [`head`] writes them. It becomes `SelfCompileError::Failed` at the compile's boundary.
pub(crate) struct NativeEmitError {
    pub(crate) words: blaze_own::String<Alloc<'static>>,
}

/// The front of a [`NativeEmitError`]'s words: `what`, then the walk's row when one was at
/// fault, then `: ` before the cause.
pub(crate) fn head<'o>(out: &'o mut blaze_own::String<Alloc<'static>>, what: &str, row: Option<usize>) -> &'o mut blaze_own::String<Alloc<'static>> {
    out.str(what);
    if let Some(row) = row {
        out.str(" (walk row ").int(row).str(")");
    }
    out.str(": ")
}

impl NativeEmitError {
    pub(crate) fn bare(what: &'static str, words: Alloc<'static>) -> Self {
        Self { words: text_in(words, |o| o.str(what)) }
    }

}

impl From<NativeEmitError> for crate::wasm64_compile::SelfCompileError {
    fn from(error: NativeEmitError) -> Self {
        Self::Failed(error.words.as_str().into())
    }
}

/// One walked row's entry bytes: made by the maker, or an unbuilt stub's code record.
enum Made<'a> {
    Entry(AVec<'a, u8>),
    Stub(AVec<'a, u8>),
}

/// How many of the walk's rows were made, and how many became unbuilt stubs.
#[derive(Clone, Copy, Default)]
pub(crate) struct NativeCounts {
    pub made: usize,
    pub stubs: usize,
}

/// The host executable of the build script whose records are `records` (crate 0 the script):
/// each instance reached from its `main` made by `builder` (the host's machine), then written by
/// blaze-export for the host's platform. A row the selector refuses below the roots becomes an
/// unbuilt stub (it prints its reason and exits 125 when called), as in the release export; any
/// other refusal stops the compile, named.
#[expect(clippy::too_many_arguments, reason = "the records' parts, the builder and the image's name")]
pub(crate) fn emit_native_from_records<'n, G: Grant + Copy>(
    records: &'n Records<'n>,
    infer_frame: &'n Frame,
    lang_crates: &'n [usize],
    body_sources: &'n dyn BodySources,
    builder: &Builder,
    grant: G,
    links: &CrateLinkTables<'_>,
    whole: blaze_ids::producer::ProducerId<blaze_ids::producer::Whole>,
    module_name: &str,
    heap: &'static blaze_own::Heap,
) -> Result<(AVec<'static, u8>, NativeCounts), NativeEmitError> {
    let words = heap.alloc();
    // A stage's error with its cause's `Display` form, in `words`.
    macro_rules! shown {
        ($what:expr, $row:expr, $why:expr) => {
            NativeEmitError { words: text_in(words, |o| head(o, $what, $row).put_display($why)) }
        };
    }
    let Some(platform) = host_platform() else {
        return Err(NativeEmitError::bare("this host has no native executable writer in blaze-export", words));
    };
    let native_platform = match platform {
        blaze_export::Platform::LinuxX86_64 => blaze_native::Platform::LinuxX86_64,
        blaze_export::Platform::LinuxArm64 => blaze_native::Platform::LinuxArm64,
        other => return Err(debugged!("a build script compiled for the host is linked on Linux only, not on", None, &other, words)),
    };
    let frame = Frame::with_reserve(1 << 30, blaze_mem::Tag::Other).map_err(|_| NativeEmitError::bare("reserving the native emit frame", words))?;
    let erased = Erased::new(&frame);
    let bump = erased.bump();
    let alloc = bump.alloc();
    let heap_alloc = heap.alloc();

    let nr = NamesRecords { records, frame: infer_frame, lang_crates, body_sources: Some(body_sources) };
    let roots = run_roots(nr.records, nr.lang_crates, builder.settings.panic, &[], nr.frame, heap_alloc, alloc)
        .map_err(|e| shown!("the build script's roots (run_roots)", None, &e))?;
    let entry = entry_of_roots(&roots);
    let personality = roots.head().personality;
    let maker_entry = match roots.shim() {
        Some(shim) => Some(shim.main.tabled),
        None => (!roots.is_empty()).then(|| roots.root(0).tabled),
    };
    let mut maker = Maker::<G, SecondCheck>::of_roots(nr, maker_entry, &roots, SecondCheck, builder, Some(crate::run_parent::command_make_watch()), heap_alloc);

    let mut walk = Walk::new_in(alloc);
    for i in 0..roots.len() {
        walk.root::<blaze_ladder::run::RunError>(roots.row(i), MOST_WALKED).map_err(|why| shown!("rooting the build script's walk", Some(i), &why))?;
    }
    let root_count = walk.len();
    let mut codes = MemoryStore::new_in(alloc);
    let mut scratch = Scratch::new_in(alloc);
    let mut made: AVec<'_, Made<'_>> = Vec::new_in(alloc);
    let mut counts = NativeCounts::default();
    let mut row = 0usize;
    while row < walk.len() {
        let symbol = walk.symbol(row);
        let kind = walk.kind(row);
        match walk.one(row, &Unrecorded, &mut codes, builder, &builder.producer, &mut maker, &grant, &EntryForm, MOST_WALKED, &mut scratch) {
            Ok(one) => match one.stepped {
                Stepped::Unkeyed(_) => {
                    let mut copied = Vec::with_capacity_in(scratch.made().len(), alloc);
                    copied.extend_from_slice(scratch.made());
                    made.push(Made::Entry(copied));
                    counts.made += 1;
                }
                Stepped::Found(_) | Stepped::Made(_) => {
                    return Err(NativeEmitError {
                        words: text_in(words, |o| head(o, "the build script's walk keyed a row", Some(row)).str("no BodyCheck record is held")),
                    });
                }
            },
            Err(why) if row >= root_count && kind == RowKind::Instance && why.scope() == blaze_ladder::scope::Scope::One => {
                let msg = text_in(alloc, |o| o.str("blaze build script: called unbuilt function: ").put_display(&why));
                let stub = make_unbuilt_stub_record(symbol, msg.as_str(), &frame, alloc, heap).map_err(|e| kept_as_words(e, |e| shown!("an unbuilt stub", Some(row), e)))?;
                made.push(Made::Stub(stub));
                counts.stubs += 1;
            }
            Err(why) => return Err(shown!("the build script's walk", Some(row), &why)),
        }
        row += 1;
    }

    // The thread-local runtime, when any row or record touches a thread-local.
    let getter_sym = blaze_ladder::symbols::tls_getter_symbol();
    let desc_sym = blaze_ladder::symbols::tls_desc_symbol();
    let ender_sym = blaze_ladder::tls_index::tls_ender_symbol();
    let mut has_tls = (0..walk.len()).any(|row| walk.kind(row) == RowKind::ThreadLocal);
    for (row, one) in made.iter().enumerate() {
        if has_tls {
            break;
        }
        let Made::Entry(bytes) = one else { continue };
        if walk.kind(row) != RowKind::Instance {
            continue;
        }
        let rec = statics::entry_record(bytes.as_slice()).map_err(|why| shown!("a code entry", Some(row), &why))?;
        let view = CodeView::read(rec).map_err(|why| shown!("a code record", Some(row), &why))?;
        has_tls = code_touches_tls(&view, getter_sym, desc_sym);
    }
    let tls_keys = if has_tls {
        let getter = make_special(Special::Getter, builder, &mut codes, alloc).map_err(|why| debugged!("making the TLS getter", None, &why, words))?;
        let ender = make_special(Special::Ender, builder, &mut codes, alloc).map_err(|why| debugged!("making the TLS ender", None, &why, words))?;
        Some((getter.key, ender.key))
    } else {
        None
    };

    let mut functions: AVec<'_, Function<'_>> = Vec::with_capacity_in(made.len() + 2, alloc);
    let mut data: AVec<'_, Data<'_>> = Vec::new_in(alloc);
    let mut seen_data: Set<Target, FixedState, _> = Set::new(SetOpts { hasher: FixedState, alloc, capacity: Some(made.len() / 4) });
    let mut tls_count = 0usize;
    for (row, one) in made.iter().enumerate() {
        let symbol = walk.symbol(row);
        let entry_bytes = match one {
            Made::Stub(stub) => {
                let view = CodeView::read(stub.as_slice()).map_err(|why| shown!("an unbuilt stub's record", Some(row), &why))?;
                functions.push(Function { symbol, record: view, tier: Tier::Fast });
                continue;
            }
            Made::Entry(bytes) => bytes.as_slice(),
        };
        let rec_bytes = statics::entry_record(entry_bytes).map_err(|why| shown!("a code entry", Some(row), &why))?;
        let space = match walk.kind(row) {
            RowKind::Instance => {
                let raw = CodeView::read(rec_bytes).map_err(|why| shown!("a code record", Some(row), &why))?;
                let view = materialize_positionless(symbol, raw, |item, site| records.source_position(item, site), &frame, bump, heap)
                    .map_err(|e| kept_as_words(e, |e| shown!("a code record's positions", Some(row), e)))?;
                functions.push(Function { symbol, record: view, tier: Tier::Fast });
                None
            }
            RowKind::Static => Some(Space::Static),
            RowKind::ThreadLocal => Some(Space::Tls),
        };
        if let Some(space) = space {
            push_datum(&mut data, &mut seen_data, &mut tls_count, Target { space, symbol }, rec_bytes, &frame, bump, heap).map_err(|e| kept_as_words(e, |e| shown!("a static's datum", Some(row), e)))?;
        }
        statics::each_vtable_datum(
            entry_bytes,
            |vtable_sym, datum_bytes| {
                push_datum(&mut data, &mut seen_data, &mut tls_count, Target { space: Space::Vtable, symbol: vtable_sym }, datum_bytes, &frame, bump, heap)
                    .map_err(|e| kept_as_words(e, |e| shown!("a vtable's datum", Some(row), e)))
            },
            |why| shown!("a vtable entry", Some(row), &why),
        )?;
    }
    let tls = match tls_keys {
        Some((getter_key, ender_key)) => {
            for (sym, key, what) in [(getter_sym, getter_key, "the TLS getter's entry"), (ender_sym, ender_key, "the TLS ender's entry")] {
                let entry = entry_of(&codes, key)
                    .map_err(|why| debugged!(what, None, &why, words))?
                    .ok_or_else(|| NativeEmitError::bare(what, words))?;
                let rec = statics::entry_record(entry).map_err(|why| shown!(what, None, &why))?;
                let view = CodeView::read(rec).map_err(|why| shown!(what, None, &why))?;
                functions.push(Function { symbol: sym, record: view, tier: Tier::Fast });
            }
            Some(TlsRuntime { descriptor: desc_sym, ender: ender_sym })
        }
        None => None,
    };
    let panic = match builder.settings.panic {
        blaze_ladder::code_records::PanicStrategy::Unwind => Panic::Unwind,
        blaze_ladder::code_records::PanicStrategy::Abort => Panic::Abort,
    };
    let image_frame = Frame::with_reserve(256 << 20, blaze_mem::Tag::Other).map_err(|_| NativeEmitError::bare("reserving the native image frame", words))?;
    let image_erased = Erased::new(&image_frame);
    let image_bump = image_erased.bump();
    let whole: &blaze_ids::producer::ProducerId<blaze_ids::producer::Whole> = blaze_own::Box::into_bump_ref(blaze_own::Box::new_in(whole, image_bump));
    let natives = native_image(links, native_platform, whole, image_bump, words)?;
    let program = ProgramIn {
        name: module_name,
        functions: functions.as_slice(),
        data: data.as_slice(),
        entry,
        panic,
        personality,
        tls,
        profile: None,
        natives: Some(&natives),
        exports: &[],
        inits: &[],
        bootstrap_init: None,
        symbol_names: &[],
    };
    let mut image: AVec<'static, u8> = Vec::new_in(heap_alloc);
    blaze_export::export(&program, platform, &mut image, heap_alloc).map_err(|why| shown!("writing the build script's executable", None, &why))?;
    Ok((image, counts))
}
