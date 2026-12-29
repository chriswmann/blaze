//! D65, D69 and D71 on the real path: a build-script unit placed by [`placed`] (its dependency
//! closure and the command's mode, before anything runs) and, when native, run by
//! [`native_outputs`]: its host binary from the module records (`script.bin`, built by the
//! interim builder's `native` mode), the same environment the wasm path gives (the unit's own
//! features, the served unit's cfg), its run key with the pinned compiler, the SDK's version
//! and any granted host tool's digest, run confined ([`crate::native_script::run_script`];
//! nothing kept here: the `Script` task's record is the cache, D115). A native failure is a
//! typed error: it is never tried again as wasm (rule 3), and a wasm failure never native.

use std::{path::Path, time::Duration};

use blaze_build_script::{
    dep_paths::MachinePaths,
    env::{DepMetadata, Given, PackageFacts},
    host_tools::{self, HostTool},
    key::{self, CMode, HostToolKey, KeyInputs, RunLimits, RunnerKey},
    native::{self, Runner},
    probe::Table,
    toolchain::{self, CInputs, Shelf, Sysroot},
};
use blaze_expand::seen::ScriptSlot;
use blaze_pins::{CLANG_JSON, CLANG_PATH};
use blaze_ids::ContentId;
use blaze_own::{AString, AVec, Alloc, String as OwnString, Vec};
use blaze_unit_graph::{UnitGraph, UnitId};
use bstd::{
    fs::Durable,
    mem::{Bytes, TASK_FRAME},
    procs::hermetic::Hermetic,
};

use crate::{
    native_facts,
    native_script::{ConfinedFiles, NativeScript, NativeScriptError, NativeScriptRun, SlotFolder, listed_under, remove, run_script, walk_tree},
    record::native_world,
    script::ScriptRun,
    script_sandbox::{
        NOT_A_FILE, Read, Tree, TreeRead, answer_now,
        dep_mount::{self, DepProducer, native::LayError},
    },
    script_slots::{self, PackageAt, SlotsError},
};

/// The deployment target every native script compiles for: its one home is blaze-build-script
/// toolchain.rs, which the keyed environment gives every script (the interim builder links the
/// scripts for the same).
pub use blaze_build_script::toolchain::MACOS_MIN;

/// Where `script` (a build-script unit) runs: native in every mode (D235,
/// [`toolchain::placement`]), naming the closure's toolchain-class crate ([`native::closure`])
/// as the cause when it holds one.
///
/// This is THE one place a script is given its runner; nothing else chooses it. It reads only
/// the graph, never the module store, so the key and the run agree before either exists. A
/// script runs with the command's [`NativeSetting`] (made once by
/// [`crate::native_setting::command_native_setting`]) or is refused by name
/// ([`NativeUnitError::NoNativeSetting`]); it is never tried as wasm (rule 3).
pub fn placed(graph: &UnitGraph<'_>, script: UnitId, alloc: Alloc<'_>) -> Runner {
    toolchain::placement(native::closure(graph, script, alloc), script)
}

/// What a command gives its native scripts. Every path absolute and canonical (Seatbelt matches
/// resolved paths).
#[derive(Clone, Copy, Debug)]
pub struct NativeSetting<'s> {
    /// The unpacked pin, `<home>/.blaze/v2/toolchain/clang/<sha256 hex>`: its name is the
    /// compiler's digest in the key.
    pub shelf: &'s str,
    /// The macOS SDK folder, resolved once by the command.
    pub sdk: &'s str,
    /// A folder of the command's own where packages held in records are written out and each
    /// run's `OUT_DIR` is made (`pkg/<key>`, `out/<key>`).
    pub work: &'s str,
    /// The deadline of one run (rule 18).
    pub deadline: Duration,
    /// The command's jobserver ([`crate::jobserver`]): each run's children share the command's
    /// workers through it. Never in a key (`blaze_build_script::env::Jobs`).
    pub jobs: &'s crate::jobserver::Jobserver,
    /// The canonical path of the content-addressed fact shim placed by this command
    /// ([`crate::native_facts::place_shim`]); `None` falls back to `placed_shim(work)`.
    pub shim: Option<&'s str>,
}

/// The native part of a run key, known before the run.
#[derive(Clone, Copy, Debug)]
pub struct NativeKeyParts<'k> {
    pub compiler: [u8; 32],
    pub target: &'k str,
    pub sysroot: &'k str,
    pub host_tools: &'k [HostToolKey<'k>],
}

/// The run key's runner for a placed script: a wasm script's adds nothing, a native one's the
/// compiler, target, headers and host tools.
pub fn runner_key<'k>(placed: Runner, parts: &NativeKeyParts<'k>) -> RunnerKey<'k> {
    match placed {
        Runner::Wasm => RunnerKey::Wasm,
        Runner::Native { .. } => RunnerKey::Native { compiler: parts.compiler, target: parts.target, sysroot: parts.sysroot, host_tools: parts.host_tools },
    }
}

/// Why a native script gave no outputs; each names the package.
#[derive(Debug)]
pub enum NativeUnitError {
    /// The command gave no native setting (no shelf, no SDK), so a native script cannot run.
    NoNativeSetting { package: String, because: String },
    /// No native module record (`script.bin`) of the package with exactly these features.
    NoModule { package: String, features: std::vec::Vec<String>, store: String },
    /// The module store could not answer the lookup.
    Lookup(crate::script_unit::ModuleLookupError),
    /// A file blaze reads to make the run (the module, the SDK's settings, a host tool).
    Read { path: String, why: String },
    /// The pin table does not say what the run needs.
    PinTable { package: String, why: String },
    /// A host tool's path in the pin table is not its resolved real path (D71).
    ToolNotReal { package: String, tool: String, path: String, real: String },
    /// A host tool the script is granted is not on this machine.
    ToolMissing { package: String, tool: String, path: String },
    /// The shelf's folder is not named by a SHA-256.
    Shelf { shelf: String },
    /// The package's or the run's folder could not be made or read.
    Files { package: String, folder: String, why: String },
    /// The run itself: refused, failed, or its outputs.
    Run(NativeScriptError),
    /// The fact shim could not be placed, prepared or read (D112, N7).
    Facts { package: String, why: String },
    /// The run failed after the fact shim refused questions, each named (D112, N7).
    FactRefused { package: String, refused: std::vec::Vec<String>, run: NativeScriptError },
    /// The run succeeded, but the fact shim refused questions it asked, each named (D235): its
    /// outputs rest on an answer nobody gave, so they are not kept (rule 3).
    AskedRefused { package: String, asked: crate::native_facts::Asked },
    /// A `links` dependency's metadata could not be resolved or laid for the run (brief N8).
    DepLinks { package: String, why: LayError },
    /// The packages its code names the folders of could not be read from its module (D238).
    Slots { package: String, why: SlotsError },
    /// Its code names the folder of `dependency` (D238), whose files the command did not hand.
    NoFolder { package: String, dependency: String },
}

impl core::fmt::Display for NativeUnitError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            NativeUnitError::NoNativeSetting { package, because } => write!(
                f,
                "the build script of {package} runs native (its closure holds {because}, D65) and this command gave no pinned C toolchain or SDK; it is not tried as wasm (rule 3)"
            ),
            NativeUnitError::NoModule { package, features, store } => write!(
                f,
                "no native build-script binary of {package} with features [{}] in {store}/build-script/modules: build it with proc_macro_modules' build-script mode and `native` (D69)",
                features.join(",")
            ),
            NativeUnitError::Lookup(error) => write!(f, "{error}"),
            NativeUnitError::Read { path, why } => write!(f, "{path}: {why}"),
            NativeUnitError::PinTable { package, why } => write!(f, "the native build script of {package}: {why}"),
            NativeUnitError::ToolMissing { package, tool, path } => write!(f, "the native build script of {package} runs the program `{tool}`, and this machine has no {path}: install it"),
            NativeUnitError::ToolNotReal { package, tool, path, real } => write!(
                f,
                "{}: host tool `{tool}` of {package}'s build script is at {path}, whose real path is {real}: the grant takes only a resolved path (D71)",
                CLANG_PATH
            ),
            NativeUnitError::Shelf { shelf } => write!(f, "{shelf}: the C toolchain's shelf folder is not named by its SHA-256 (D69)"),
            NativeUnitError::Files { package, folder, why } => write!(f, "{folder} (the native build script of {package}): {why}"),
            NativeUnitError::Run(error) => write!(f, "{error}"),
            NativeUnitError::DepLinks { package, why } => write!(f, "the native build script of {package}: {why}"),
            NativeUnitError::Slots { package, why } => write!(f, "the native build script of {package}: {why}"),
            NativeUnitError::NoFolder { package, dependency } => {
                write!(f, "the native build script of {package} names the folder of {dependency}, a package it depends on (D238), and the command handed none of its files")
            }
            NativeUnitError::Facts { package, why } => write!(f, "the native build script of {package}: {why}"),
            NativeUnitError::FactRefused { package, refused, run } => write!(
                f,
                "the native build script of {package} asked what no pinned fact answers (the fact shim refused with exit 127, D112): {}; then: {run}",
                refused.join("; ")
            ),
            NativeUnitError::AskedRefused { package, asked } => {
                f.write_str("the native build script of ")?;
                f.write_str(package)?;
                f.write_str(" went on after the fact shim refused (exit 127, D235): ")?;
                for (at, question) in asked.refused.iter().enumerate() {
                    f.write_str(if at == 0 { "" } else { "; " })?;
                    f.write_str(question)?;
                }
                f.write_str("; its outputs are not kept (rule 3)")
            }
        }
    }
}

impl core::error::Error for NativeUnitError {}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 15)]));
    }
    out
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// The `Version` of an `SDKSettings.json`'s text as written: its top-level key's string, read
/// by the SDK's one home (blaze-apple-sdk), so the run key and the linker hold one identity.
pub fn sdk_version(settings: &str) -> Option<&str> {
    blaze_apple_sdk::settings_version(settings).map(|(written, _)| written)
}

/// A file's bytes through the effect layer.
fn read_file(folder: &str, name: &str) -> Result<std::vec::Vec<u8>, NativeUnitError> {
    let failed = |why: String| NativeUnitError::Read { path: format!("{folder}/{name}"), why };
    let (io, root) = native_world(Path::new(folder)).map_err(|e| failed(e.to_string()))?;
    let cx = io.cx(Duration::from_secs(60), TASK_FRAME).map_err(|_| failed("its world stopped".to_owned()))?;
    let mut bytes = Bytes::new_in(cx.frame(), "a native build script's input");
    let path = bstd::path::Path::new(name).map_err(|_| failed("not a relative path".to_owned()))?;
    root.read_all(&cx, &path, &mut bytes).map_err(|e| failed(e.to_string()))?;
    Ok(bytes.as_slice().to_vec())
}

/// A file's SHA-256, whatever its length.
fn digest_file(folder: &str, name: &str) -> Result<[u8; 32], NativeUnitError> {
    crate::native_script::digest_file(folder, name).map_err(|why| NativeUnitError::Read { path: format!("{folder}/{name}"), why })
}

/// Deadline for staging or cleaning a native build-script work tree (`fresh_folder`,
/// `remove_tree_under`). Large C crates like `aws-lc-sys` write thousands of source files
/// concurrently with other workers, so 60s can trip under load; 300s remains a hard bound
/// against hangs (rule 18).
const WORK_TREE_DEADLINE: Duration = Duration::from_secs(300);

/// Removes `<work>/<rel>` (files, then nested directories deepest-first, then `<rel>` itself)
/// through `bstd`, never touching ambient `std::fs`.
fn remove_tree_under(work: &str, rel: &str, alloc: Alloc<'_>) {
    let Ok((io, root)) = native_world(Path::new(work)) else { return };
    let Ok(cx) = io.cx(WORK_TREE_DEADLINE, TASK_FRAME) else { return };
    let full = blaze_own::format_in!(alloc, "{work}/{rel}");
    if let Some((dirs, files)) = walk_tree(full.as_str(), alloc) {
        for file in files.iter() {
            let sub = blaze_own::format_in!(alloc, "{rel}/{}", file.as_str());
            if let Ok(path) = bstd::path::Path::new(sub.as_str()) {
                let _ = root.remove(&cx, &path, Durable::No);
            }
        }
        // `walk_tree` sorts paths lexicographically by bytes, so reverse order visits every child
        // directory before its parent (`a/b` before `a`).
        for dir in dirs.iter().rev() {
            let sub = blaze_own::format_in!(alloc, "{rel}/{}", dir.as_str());
            if let Ok(path) = bstd::path::Path::new(sub.as_str()) {
                let _ = root.remove_dir(&cx, &path, Durable::No);
            }
        }
    }
    if let Ok(path) = bstd::path::Path::new(rel) {
        let _ = root.remove_dir(&cx, &path, Durable::No);
    }
}

/// Removes a single native build-script invocation's private work folders and lock files (each
/// named relative to `work`) when the run ends (whether `Ok` or `Err`). Must be declared before
/// any lock handle (`ShimRun`) so the lock fd closes before the lock file is unlinked.
pub(crate) struct RunWorkGuard<'w, 'a> {
    work: &'w str,
    dirs: AVec<'a, AString<'a>>,
    files: AVec<'a, AString<'a>>,
    alloc: Alloc<'a>,
}

impl<'w, 'a> RunWorkGuard<'w, 'a> {
    pub(crate) fn new(work: &'w str, alloc: Alloc<'a>) -> Self {
        Self { work, dirs: Vec::new_in(alloc), files: Vec::new_in(alloc), alloc }
    }

    pub(crate) fn push_dir(&mut self, rel: AString<'a>) {
        self.dirs.push(rel);
    }

    pub(crate) fn push_file(&mut self, rel: AString<'a>) {
        self.files.push(rel);
    }
}

impl Drop for RunWorkGuard<'_, '_> {
    fn drop(&mut self) {
        for rel in self.dirs.iter() {
            remove_tree_under(self.work, rel.as_str(), self.alloc);
        }
        if !self.files.is_empty()
            && let Ok((io, root)) = native_world(Path::new(self.work))
            && let Ok(cx) = io.cx(Duration::from_secs(60), TASK_FRAME)
        {
            for rel in self.files.iter() {
                if let Ok(path) = bstd::path::Path::new(rel.as_str()) {
                    let _ = root.remove(&cx, &path, Durable::No);
                }
            }
        }
    }
}

/// `work/<rel>/` made to hold exactly `files` (none when `files` is empty: an empty folder):
/// what an earlier run left there is removed completely (subdirectories included) first.
pub(crate) fn fresh_folder(work: &str, rel: &str, files: &[(String, std::vec::Vec<u8>)], package: &str, alloc: Alloc<'_>) -> Result<String, NativeUnitError> {
    let folder = format!("{work}/{rel}");
    let failed = |why: String| NativeUnitError::Files { package: package.to_owned(), folder: folder.clone(), why };
    if Path::new(&folder).exists() {
        remove_tree_under(work, rel, alloc);
    }
    let (io, root) = native_world(Path::new(work)).map_err(|e| failed(e.to_string()))?;
    let cx = io.cx(WORK_TREE_DEADLINE, TASK_FRAME).map_err(|_| failed("its world stopped".to_owned()))?;
    let marker = ".blaze-made";
    let made: [(String, std::vec::Vec<u8>); 1] = [(marker.to_owned(), std::vec::Vec::new())];
    let all = if files.is_empty() { &made[..] } else { files };
    for (name, bytes) in all {
        let under = format!("{rel}/{name}");
        let path = bstd::path::Path::new(&under).map_err(|_| failed(format!("{name}: not a relative path")))?;
        let file = root.create(&cx, &path).map_err(|e| failed(format!("{name}: {e}")))?;
        // A failed write closes the file before its error is told: the handle is linear, and
        // `?` on the write left it open, dropped.
        if let Err(e) = file.write_at(&cx, 0, bytes, Durable::No) {
            return Err(match file.close(&cx, Durable::No) {
                Ok(_) => failed(format!("{name}: {e}")),
                Err(closed) => failed(format!("{name}: {e}; and its close: {closed}")),
            });
        }
        file.close(&cx, Durable::No).map_err(|e| failed(format!("{name}: {e}")))?;
        #[cfg(unix)]
        if bytes.starts_with(b"#!") {
            use std::os::unix::fs::PermissionsExt as _;
            let full = format!("{work}/{under}");
            let _ = std::fs::set_permissions(&full, std::fs::Permissions::from_mode(0o755));
        }
    }
    if files.is_empty() {
        remove(&folder, marker).map_err(|e| failed(e.to_string()))?;
    }
    Ok(folder)
}

/// When `path` last changed (its `ctime`, which no program can set).
fn changed_at(path: &str) -> std::io::Result<(i64, i64)> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::symlink_metadata(path)?;
    Ok((meta.ctime(), meta.ctime_nsec()))
}

/// The folder of a profile folder that holds each unit's `OUT_DIR`, as cargo names it.
const BUILDS_FOLDER: &str = "build";

/// What a run left directly in its private profile folder beside [`BUILDS_FOLDER`], by name.
fn left_in_profile(profile: &str) -> std::io::Result<std::vec::Vec<String>> {
    let mut left = std::vec::Vec::new();
    for entry in std::fs::read_dir(profile)? {
        let name = entry?.file_name();
        if name != BUILDS_FOLDER {
            left.push(name.to_string_lossy().into_owned());
        }
    }
    left.sort_unstable();
    Ok(left)
}

/// Why a run's private copy of a fetched package (`files`, laid under `folder` before `laid_at`)
/// cannot be thrown away (D236): the script changed or removed a file the package came with.
/// The crate is compiled from the package's own text, so the change would be lost without a
/// word where cargo compiles the changed file. A file it added is no such loss: a crate that
/// names it is told it is missing. Only a file whose `ctime` is not before `laid_at` is read
/// again, so a run that wrote nothing costs one look per file.
fn copy_changed(folder: &str, files: &[(String, std::vec::Vec<u8>)], laid_at: (i64, i64)) -> Option<String> {
    for (name, bytes) in files {
        let path = format!("{folder}/{name}");
        let same = match changed_at(&path) {
            Ok(at) if at < laid_at => true,
            Ok(_) => std::fs::read(&path).is_ok_and(|now| now == *bytes),
            Err(_) => false,
        };
        if !same {
            return Some(format!("the script changed `{name}`, a file its package came with: the crate is compiled from the package as fetched, so the change would be lost (D236)"));
        }
    }
    None
}

/// A fetched package whose record holds a submodule it does not populate is refused: its folder
/// laid without it would answer a read there with nothing.
fn no_submodule(submodules: &[(String, [u8; 20])], package: &str) -> Result<(), NativeUnitError> {
    let Some((sub, commit)) = submodules.first() else { return Ok(()) };
    Err(NativeUnitError::Files {
        package: package.to_owned(),
        folder: sub.clone(),
        why: format!("package contains unpopulated git submodule `{sub}` at commit {}; native build-script materialization refuses unpopulated submodules", hex(commit)),
    })
}

/// `script`'s outputs, run native and confined. `serves` is the unit it serves (its cfg is the
/// script's `CARGO_CFG_*`), `because` the toolchain-class unit that made it native (for the
/// error when no setting is given).
/// `producers` are the runs of its `links` dependencies, each with its `links` (brief N8):
/// `deps`' paths are resolved against them, laid read-only for the run.
#[allow(clippy::too_many_arguments)]
pub fn native_outputs<'a>(
    setting: &crate::script_unit::Setting<'_>,
    graph: &UnitGraph<'_>,
    script: UnitId,
    serves: UnitId,
    because: UnitId,
    tree: Tree,
    root: crate::script_sandbox::ScriptRoot,
    deps: &[DepMetadata<'_>],
    producers: &[(&str, &DepProducer)],
    alloc: Alloc<'a>,
) -> Result<ScriptRun<'a>, NativeUnitError> {
    let unit = &graph.units[script.index()];
    let (name, version) = (unit.name.as_str(), unit.version.as_str());
    let pkg = || format!("{name} {version}");
    let Some(native) = setting.native else {
        let because = &graph.units[because.index()];
        return Err(NativeUnitError::NoNativeSetting { package: pkg(), because: format!("{} {}", because.name.as_str(), because.version.as_str()) });
    };

    // The host binary the interim builder made with exactly the unit's features.
    let features: std::vec::Vec<&str> = unit.features.iter().map(|f| f.as_str()).collect();
    let module = crate::script_unit::module_of_native_files(setting.store, name, version, &features, setting.host, setting.files_digest, setting.deps_digest, setting.made).map_err(NativeUnitError::Lookup)?.ok_or_else(|| NativeUnitError::NoModule {
        package: pkg(),
        features: features.iter().map(|f| (*f).to_owned()).collect(),
        store: setting.store.display().to_string(),
    })?;
    // Seatbelt matches resolved paths: the store may be named through a link.
    let module = std::fs::canonicalize(&module).map_err(|e| NativeUnitError::Read { path: module.display().to_string(), why: e.to_string() })?;
    let module = module.to_str().ok_or_else(|| NativeUnitError::Read { path: module.display().to_string(), why: "not UTF-8".to_owned() })?.to_owned();
    let program = format!("{module}/script.bin");
    // D238: the packages whose folders its code names, each opened for the run at its slot.
    let asked_slots = script_slots::asked(Path::new(&module), graph, script).map_err(|why| NativeUnitError::Slots { package: pkg(), why })?;
    let module_digest = digest_file(&module, "script.bin")?;

    // The same environment as the wasm path: the unit's features, the served unit's cfg.
    let serves_unit = &graph.units[serves.index()];
    let facts = PackageFacts { name, version, meta: graph.meta_of(unit.package).map(|meta| meta.vars()), links: unit.links.as_ref().map(|l| l.as_str()) };
    // Brief N8: the key holds each `links` value in the record's form (the wasm sight: a
    // function of the producers' records alone) and what the producers serve (`views.key`
    // below), as a wasm reader's key does; the run is given the values as IT sees them (laid
    // below). A value under neither of a producer's trees is refused here, naming it.
    let dep_error = |why: LayError| NativeUnitError::DepLinks { package: pkg(), why };
    // D236: a path of the machine is passed as written where the run's host reads are traced.
    let machine = if Hermetic::traces() { MachinePaths::Traced } else { MachinePaths::Refused };
    let held = dep_mount::held(producers, deps, machine, alloc).map_err(|e| dep_error(LayError::View(e)))?;
    let mut given: AVec<'a, (&str, &DepProducer)> = Vec::with_capacity_in(held.len(), alloc);
    for (links, producer) in held.iter() {
        given.push((links.as_str(), producer));
    }
    let producers = &given[..];
    let viewed = dep_mount::view_with_stored(&tree, producers, deps, machine, alloc).map_err(|e| dep_error(LayError::View(e)))?;
    let mut keyed: AVec<'a, DepMetadata<'_>> = Vec::new_in(alloc);
    for (dep, value) in deps.iter().zip(viewed.values.iter()) {
        keyed.push(DepMetadata { links: dep.links, key: dep.key, value: value.as_str() });
    }
    let given = Given { package: facts, seen: root.seen(), features: &unit.features, target_cfg: &serves_unit.cfg, target: setting.target, host: setting.host, deps: &keyed };
    let env = blaze_build_script::env(&given, alloc);

    // D71: the host tools the table grants this package, each at its real path, by digest.
    let pin = |why: String| NativeUnitError::PinTable { package: pkg(), why };
    let table = host_tools::host_tools(CLANG_JSON, setting.host, alloc).map_err(|e| pin(e.to_string()))?;
    let tools: AVec<'a, HostTool<'_>> = host_tools::granted(&table, name, &native::packages(graph, script, alloc), alloc);
    // Every granted program is keyed at its real path: the tool under its name, then each
    // program it starts under `<tool>+<path>` (sorted after the tool's own name, in the table's
    // sorted order); a shelf row's program (nm-row: nm, the shelf's llvm-nm) under the shelf.
    let mut programs: AVec<'a, (blaze_own::AString<'a>, blaze_own::AString<'a>, HostTool<'_>)> = Vec::new_in(alloc);
    for tool in tools.iter() {
        for (at, program) in tool.programs_in(native.shelf, alloc).into_iter().enumerate() {
            let mut name: blaze_own::AString<'a> = blaze_own::String::from_str_in(tool.name, alloc);
            if at > 0 {
                name.push('+');
                name.push_str(program.as_str());
            }
            programs.push((name, program, *tool));
        }
    }
    let mut tool_keys: AVec<'a, HostToolKey<'_>> = Vec::new_in(alloc);
    for (name, program, tool) in programs.iter() {
        let program = program.as_str();
        let real = match std::fs::canonicalize(program) {
            Ok(real) => real,
            // Not on this machine: the tool finds none either (`links_followed`).
            Err(why) if tool.links_followed && program != tool.path && why.kind() == std::io::ErrorKind::NotFound => continue,
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Err(NativeUnitError::ToolMissing { package: pkg(), tool: tool.name.to_owned(), path: program.to_owned() }),
            Err(why) => return Err(NativeUnitError::Read { path: program.to_owned(), why: why.to_string() }),
        };
        if real.as_os_str() != program && !tool.links_followed {
            return Err(NativeUnitError::ToolNotReal { package: pkg(), tool: tool.name.to_owned(), path: program.to_owned(), real: real.display().to_string() });
        }
        let read = real.to_str().ok_or_else(|| NativeUnitError::Read { path: program.to_owned(), why: "it leads to a path that is not UTF-8".to_owned() })?;
        let (dir, file) = read.rsplit_once('/').unwrap_or(("/", read));
        let digest = digest_file(if dir.is_empty() { "/" } else { dir }, file)?;
        tool_keys.push(HostToolKey::of(tool, name.as_str(), digest));
    }

    // The key: the compiler by its shelf digest, the SDK by its version (D69), the tools.
    let sysroot_key = match toolchain::sysroot(CLANG_JSON, setting.host) {
        Ok(Sysroot::MacosSdk) => {
            let text = |file: &str| -> Result<String, NativeUnitError> {
                String::from_utf8(read_file(native.sdk, file)?).map_err(|_| NativeUnitError::Read { path: format!("{}/{file}", native.sdk), why: "it is not UTF-8".to_owned() })
            };
            let (settings, built) = (text(blaze_apple_sdk::SETTINGS)?, text(blaze_apple_sdk::SYSTEM_VERSION)?);
            let (_, id) = blaze_apple_sdk::identity_of(&settings, &built).map_err(|why| NativeUnitError::Read { path: native.sdk.to_owned(), why: format!("{why}, which a native script's key holds (D69)") })?;
            blaze_own::format_in!(alloc, "macos-sdk {id}")
        }
        Ok(Sysroot::LinuxHost) => {
            let bytes = read_file(native.sdk, toolchain::LINUX_HOST_SYSROOT_MARKER)?;
            let digest = hex(&blaze_sha256::digest(&bytes));
            blaze_own::format_in!(alloc, "linux-host {digest}")
        }
        Ok(Sysroot::Pinned { .. }) => return Err(pin(format!("{}: {}'s pinned sysroot is not fetched yet (D69)", CLANG_PATH, setting.host))),
        Err(error) => return Err(pin(error.to_string())),
    };
    let compiler = hex32(native.shelf.rsplit('/').next().unwrap_or("")).ok_or_else(|| NativeUnitError::Shelf { shelf: native.shelf.to_owned() })?;
    let parts = NativeKeyParts { compiler, target: setting.host, sysroot: sysroot_key.as_str(), host_tools: &tool_keys };
    // The answers the run's fact shim gives `rustc` and `cargo` (D235, fact_shim::KEYED): the
    // side's probe table, held in the key as a wasm run's are (rule 21).
    let table = Table { rows: &setting.table };
    let inputs = KeyInputs {
        module: module_digest,
        env: &env,
        answers: table.id(),
        c_mode: CMode::Built,
        limits: RunLimits::STANDARD,
        runner: runner_key(Runner::Native { because }, &parts),
    };
    let mut scratch: AVec<'_, u8> = Vec::new_in(alloc);
    // What the producers serve is in the key, as for a wasm reader (rule 21).
    let base: ContentId = viewed.views.key(key::base(&inputs, &mut scratch));
    // D238: a package it depends on whose folder it opens is an input no other part holds (the
    // module is its code alone). The dependencies' digest names each one's source: a lock pin,
    // or a path package's own files.
    let base = match asked_slots.iter().any(|(slot, _)| *slot != ScriptSlot::OWN) {
        false => base,
        true => {
            let deps = setting.deps_digest.ok_or_else(|| NativeUnitError::Files {
                package: pkg(),
                folder: module.clone(),
                why: "its code names the folder of a package it depends on, and the command gave no digest of its dependencies to key it by (rule 21)".to_owned(),
            })?;
            let mut hasher = blaze_ids::Hasher::new("blaze native build script over the folders of its dependencies 1");
            hasher.update(&base.0);
            hasher.update(deps.as_bytes());
            hasher.finish()
        }
    };
    // The package on disk (a workspace member's folder as it is; a fetched package written out
    // under its private run folder) and a private empty `OUT_DIR`. Each invocation uses its own
    // unique `run_key` (`<key_hex>-<cmd_id>-<seq>`) from the command's jobserver so concurrent
    // runs of the same build-script key (same command or separate processes) never collide on
    // `pkg/`, `out/`, `facts/`, or `deps/`.
    let key_hex = hex(&base.0);
    let (cmd_id, run_seq) = native.jobs.next_run_id();
    let run_key = blaze_own::format_in!(alloc, "{key_hex}-{cmd_id}-{run_seq}");
    let mut work_guard = RunWorkGuard::new(native.work, alloc);
    // `written_root`: a fetched tree written out whose package is a folder in it (a git
    // dependency's repository, D230): granted read-only beside the package, as a member's
    // workspace root is, so `$CARGO_MANIFEST_DIR/../../vendor/x` reads the tree.
    let (package_dir, ws_root_dir, listed, written_root): (String, Option<String>, Option<AVec<'a, AString<'a>>>, Option<String>) = match &tree {
        // Already the resolved root (`RealRoot`, the edge's one realpath, as Seatbelt matches
        // paths): not resolved again. For a workspace member (`root.seen()` = `/workspace/<rel>`),
        // `package_dir` (CARGO_MANIFEST_DIR + cwd) is `<workspace>/<rel>`, while the workspace
        // root itself remains granted read-only so workspace-relative reads still succeed.
        // Walking and hashing the full workspace is deferred until after the run, and skipped
        // entirely when confined certification proves a smaller exact read set.
        Tree::Dir(dir) => {
            let ws_real = dir.path().to_str().ok_or_else(|| NativeUnitError::Files { package: pkg(), folder: dir.path().display().to_string(), why: "not UTF-8".to_owned() })?.to_owned();
            let seen_str = root.seen().to_string();
            let rel = seen_str.strip_prefix("/workspace").unwrap_or("").trim_start_matches('/');
            let pkg_path = if rel.is_empty() { dir.path().to_path_buf() } else { std::fs::canonicalize(dir.path().join(rel)).unwrap_or_else(|_| dir.path().join(rel)) };
            let pkg_real = pkg_path.to_str().ok_or_else(|| NativeUnitError::Files { package: pkg(), folder: pkg_path.display().to_string(), why: "not UTF-8".to_owned() })?.to_owned();
            (pkg_real, Some(ws_real), None, None)
        }
        Tree::Mem { files, submodules, .. } => {
            no_submodule(submodules, &pkg())?;
            let pkg_rel = blaze_own::format_in!(alloc, "pkg/{}", run_key.as_str());
            let dir = fresh_folder(native.work, pkg_rel.as_str(), files, &pkg(), alloc)?;
            work_guard.push_dir(pkg_rel);
            let mut names = Vec::with_capacity_in(files.len(), alloc);
            for (n, _) in files.iter() {
                names.push(OwnString::from_str_in(n.as_str(), alloc));
            }
            // The tree is written whole; the package is at the root's folder in it (`""` for a
            // registry crate, whose tree is its package; a git package's dir, D230), the
            // folder `CARGO_MANIFEST_DIR` and the cwd name, never the written root.
            match root.seen().folder() {
                "" => (dir, None, Some(names), None),
                folder => (format!("{dir}/{folder}"), None, Some(names), Some(dir)),
            }
        }
    };
    // D241: `OUT_DIR` as cargo lays it, `<profile>/build/<unit>/out`, in a profile folder of this
    // run's own. A script may write there too, as j4rs does (`OUT_DIR/../../../jassets`): it is
    // thrown away after the run, and what was left is named in the record's warnings.
    let profile_rel = blaze_own::format_in!(alloc, "out/{}", run_key.as_str());
    let profile_dir = fresh_folder(native.work, profile_rel.as_str(), &[], &pkg(), alloc)?;
    let unit_folder = env.get("OUT_DIR").and_then(|seen| seen.rsplit('/').nth(1)).filter(|unit| !unit.is_empty()).unwrap_or(name);
    let out_rel = blaze_own::format_in!(alloc, "{}/{BUILDS_FOLDER}/{unit_folder}/out", profile_rel.as_str());
    let out_dir = fresh_folder(native.work, out_rel.as_str(), &[], &pkg(), alloc)?;
    work_guard.push_dir(profile_rel);
    let clang_major = toolchain::clang_major(CLANG_JSON).map_err(|e| pin(e.to_string()))?;
    let c = CInputs { shelf: Shelf { dir: native.shelf, clang_major }, sysroot: native.sdk, out_dir: &out_dir, package: &package_dir, seen: root.seen(), macos_min: MACOS_MIN };
    // N7: the fact shim the command placed in its work folder, and this run's facts folder.
    // A native run's probes are answered from the pins through the fact shim; the questions
    // asked become reads in the wasm path's fact form (native_facts::reads).
    let pins = setting.spawn_setting.pins.as_ref();
    let facts_error = |e: native_facts::NativeFactsError| NativeUnitError::Facts { package: pkg(), why: e.to_string() };
    let fallback_shim;
    let shim: &str = match native.shim {
        Some(path) => path,
        None => {
            fallback_shim = native_facts::placed_shim(native.work, None).map_err(facts_error)?;
            fallback_shim.as_str()
        }
    };
    let facts = native_facts::prepare(shim, native.work, run_key.as_str(), pins, setting.host, &table, &tools, alloc).map_err(facts_error)?;
    work_guard.push_dir(blaze_own::format_in!(alloc, "facts/{}", run_key.as_str()));
    work_guard.push_file(blaze_own::format_in!(alloc, "facts/{}.lock", run_key.as_str()));
    // The home's file area: each file the script leaves goes there by digest, renamed, never
    // read whole (librocksdb-sys's 810 MB archive); made once, canonical as Seatbelt's paths.
    let area = setting.store.join(blaze_build_script::outputs::FILE_AREA);
    let area_failed = |why: String| NativeUnitError::Files { package: pkg(), folder: area.display().to_string(), why };
    std::fs::create_dir_all(&area).map_err(|e| area_failed(e.to_string()))?;
    let area = std::fs::canonicalize(&area).map_err(|e| area_failed(e.to_string()))?;
    let area = area.to_str().ok_or_else(|| area_failed("not UTF-8".to_owned()))?.to_owned();
    // Brief N8: the producers' trees laid read-only under this run's own folder, each value as
    // this run sees it; what the script prints under them is kept in the record's form.
    let deps_rel = blaze_own::format_in!(alloc, "deps/{}", run_key.as_str());
    let laid = dep_mount::native::lay_with_area(native.work, deps_rel.as_str(), Some(Path::new(&area)), producers, deps, machine, alloc).map_err(dep_error)?;
    work_guard.push_dir(deps_rel);
    let mut run_deps: AVec<'a, DepMetadata<'_>> = Vec::new_in(alloc);
    for (dep, value) in deps.iter().zip(laid.values.iter()) {
        run_deps.push(DepMetadata { links: dep.links, key: dep.key, value: value.as_str() });
    }
    let run_env = blaze_build_script::env(&Given { deps: &run_deps, ..given }, alloc);
    let mut laid_folders: AVec<'a, &str> = Vec::new_in(alloc);
    for folder in laid.folders.iter() {
        laid_folders.push(folder.as_str());
    }
    let mut dep_reads: AVec<'a, &str> = Vec::new_in(alloc);
    if let Some(ws) = ws_root_dir.as_deref().filter(|&ws| ws != package_dir.as_str()) {
        dep_reads.push(ws);
    }
    if let Some(written) = written_root.as_deref() {
        dep_reads.push(written);
    }
    dep_reads.extend_from_slice(&laid_folders);
    dep_reads.push(&profile_dir);
    let mut dep_shown: AVec<'a, (&str, &str)> = Vec::new_in(alloc);
    for (real, shown) in laid.shown.iter() {
        dep_shown.push((real.as_str(), shown.as_str()));
    }
    // D236: a fetched package's folder is a private copy, thrown away after the run, so the
    // script may write in it as it may in cargo's (qdrant-client writes test files there).
    let copied = match &tree {
        Tree::Mem { files, .. } => Some((written_root.as_deref().unwrap_or(package_dir.as_str()), &files[..])),
        Tree::Dir(_) => None,
    };
    let mut copies: AVec<'a, &str> = Vec::new_in(alloc);
    copies.push(&profile_dir);
    if let Some((folder, _)) = copied {
        copies.push(folder);
        if folder != package_dir.as_str() {
            copies.push(&package_dir);
        }
    }
    // D238: each package its code names the folder of, opened where its files are: its own, a
    // path package's own folder, or a fetched one's tree laid for this run alone (read-only: a
    // dependency's files are shared with its other readers in cargo's build too).
    let mut slot_dirs: AVec<'a, (ScriptSlot, AString<'a>)> = Vec::with_capacity_in(asked_slots.len(), alloc);
    work_guard.push_dir(blaze_own::format_in!(alloc, "slots/{}", run_key.as_str()));
    for (slot, package) in asked_slots.iter() {
        if *slot == ScriptSlot::OWN {
            slot_dirs.push((*slot, OwnString::from_str_in(&package_dir, alloc)));
            continue;
        }
        let dependency = || graph.units.iter().find(|unit| unit.package == *package).map_or_else(|| format!("slot {}", slot.at()), |unit| format!("{} {}", unit.name.as_str(), unit.version.as_str()));
        let handed = setting.packages.iter().find(|handed| handed.slot == *slot).ok_or_else(|| NativeUnitError::NoFolder { package: pkg(), dependency: dependency() })?;
        let dir = match &handed.at {
            PackageAt::Folder(dir) => OwnString::from_str_in(dir, alloc),
            PackageAt::Fetched { tree: Tree::Mem { files, submodules, .. }, root } => {
                no_submodule(submodules, &dependency())?;
                let rel = blaze_own::format_in!(alloc, "slots/{}/{}", run_key.as_str(), slot.at());
                let dir = fresh_folder(native.work, rel.as_str(), files, &dependency(), alloc)?;
                match root.seen().folder() {
                    "" => OwnString::from_str_in(&dir, alloc),
                    folder => blaze_own::format_in!(alloc, "{dir}/{folder}"),
                }
            }
            PackageAt::Fetched { tree: Tree::Dir(_), .. } => return Err(NativeUnitError::NoFolder { package: pkg(), dependency: dependency() }),
        };
        slot_dirs.push((*slot, dir));
    }
    let mut slot_folders: AVec<'a, SlotFolder<'_>> = Vec::with_capacity_in(slot_dirs.len(), alloc);
    for (slot, dir) in slot_dirs.iter() {
        slot_folders.push(SlotFolder { slot: *slot, folder: dir.as_str() });
    }
    let run = NativeScript {
        key: base,
        files: &area,
        program: &program,
        c,
        env: &run_env,
        reads: &dep_reads,
        copies: &copies,
        shown: &dep_shown,
        folders: &slot_folders,
        host_tools: &tools,
        facts: Some(&facts),
        jobs: Some(native.jobs),
        confined: None,
        limits: RunLimits::STANDARD,
        deadline: native.deadline,
    };
    let laid_at = copied.map(|_| changed_at(&out_dir)).transpose().map_err(|e| NativeUnitError::Files { package: pkg(), folder: out_dir.clone(), why: e.to_string() })?;
    let ran = run_script(&run, alloc);
    if ran.is_ok()
        && let (Some((folder, files)), Some(laid_at)) = (copied, laid_at)
        && let Some(why) = copy_changed(folder, files, laid_at)
    {
        return Err(NativeUnitError::Files { package: pkg(), folder: folder.to_owned(), why });
    }
    let asked = native_facts::reads(&facts, pins, alloc).map_err(facts_error)?;
    let mut ran = match ran {
        Ok(ran) => ran,
        Err(run) if !asked.refused.is_empty() => return Err(NativeUnitError::FactRefused { package: pkg(), refused: asked.refused, run }),
        Err(run) => return Err(NativeUnitError::Run(run)),
    };
    // A refused question fails the run even when the script went on (rule 3): a try-compile
    // refused reads as "not supported" to autocfg, so its outputs would be a guess.
    if !asked.refused.is_empty() {
        return Err(NativeUnitError::AskedRefused { package: pkg(), asked });
    }
    let left = left_in_profile(&profile_dir).map_err(|e| NativeUnitError::Files { package: pkg(), folder: profile_dir.clone(), why: e.to_string() })?;
    for left in left {
        ran.outputs.warnings.push(blaze_own::format_in!(alloc, "the script left `{left}` in the target folder, outside OUT_DIR: blaze does not keep it (D241)"));
    }

    // Prefer a kernel-confined certified read set for workspace members: proves that the script
    // produces byte-identical outputs when Seatbelt/Landlock grants ONLY the recorded paths,
    // avoiding walking/hashing the entire workspace and preventing spurious incremental wakes.
    let certified = match ws_root_dir.as_deref() {
        Some(ws_real) => certify_member_reads(
            CertifyInput {
                tree: &tree,
                ws_real,
                pkg_real: &package_dir,
                out_dir: &out_dir,
                work: native.work,
                key_hex: run_key.as_str(),
                package_label: name,
                run: &run,
                laid_folders: &laid_folders,
                shim: Some(shim),
                pins,
                host: setting.host,
                table,
                ran: &ran,
                asked: &asked,
            },
            alloc,
        ),
        None => None,
    };
    let specs: AVec<'a, (&'static str, AString<'a>, Option<ContentId>)> = match certified {
        Some(specs) => specs,
        None => {
            let names: AVec<'a, AString<'a>> = match listed {
                Some(names) => names,
                None => {
                    let ws_real = ws_root_dir.as_deref().unwrap_or(package_dir.as_str());
                    match listed_under(ws_real) {
                        Ok(entries) => {
                            let mut out = Vec::with_capacity_in(entries.len(), alloc);
                            for entry in entries {
                                out.push(OwnString::from_str_in(entry.name.as_str(), alloc));
                            }
                            out
                        }
                        Err(e) => return Err(NativeUnitError::Files { package: pkg(), folder: ws_root_dir.unwrap_or(package_dir), why: e.to_string() }),
                    }
                }
            };
            let mut out = Vec::with_capacity_in(names.len(), alloc);
            for rel in names {
                let subject = blaze_own::format_in!(alloc, "file:{}", rel.as_str());
                let digest = match answer_now(&tree, subject.as_str()) {
                    Ok(digest) => digest,
                    Err(e) => return Err(NativeUnitError::Files { package: pkg(), folder: package_dir, why: e.0 }),
                };
                out.push(("file:", rel, digest));
            }
            out
        }
    };
    let mut reads: std::vec::Vec<Read> = std::vec::Vec::with_capacity(specs.len());
    for (prefix, rel, digest) in specs.iter() {
        let subject = format!("{prefix}{}", rel.as_str());
        reads.push(Read { subject, digest: *digest });
    }
    // The facts the script asked (N7), each with the pins' answer now (`None` where refused).
    reads.extend(asked.reads);
    // The host files its traced run read (D235), each with its answer just after the run.
    reads.extend(ran.host_reads);
    Ok(ScriptRun { outputs: ran.outputs, base, reads, fuel: 0, peak_memory: 0, spawns: 0 })
}

#[derive(Debug, PartialEq, Eq)]
enum RerunTarget<'a> {
    WorkspaceRel(AString<'a>),
    OutDir,
    WorkspaceRoot,
    Escape,
}

fn strip_dir_prefix<'p>(path: &'p str, dir: &str) -> Option<&'p str> {
    let rest = path.strip_prefix(dir)?;
    if rest.is_empty() {
        Some("")
    } else {
        rest.strip_prefix('/')
    }
}

fn normalize_under_workspace<'a>(base_rel: &str, raw_rel: &str, alloc: Alloc<'a>) -> RerunTarget<'a> {
    let mut segs: AVec<'a, &str> = Vec::new_in(alloc);
    if !base_rel.is_empty() {
        for seg in base_rel.split('/') {
            if !seg.is_empty() {
                segs.push(seg);
            }
        }
    }
    for seg in raw_rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if segs.pop().is_none() {
                    return RerunTarget::Escape;
                }
            }
            part => segs.push(part),
        }
    }
    if segs.is_empty() {
        return RerunTarget::WorkspaceRoot;
    }
    let mut out: AString<'a> = OwnString::new_in(alloc);
    for (idx, seg) in segs.iter().enumerate() {
        if idx > 0 {
            out.push('/');
        }
        out.push_str(seg);
    }
    RerunTarget::WorkspaceRel(out)
}

/// Resolves a `cargo:rerun-if-changed=<raw>` path to a normalized workspace-relative path.
/// Returns `WorkspaceRoot` or `Escape` when the path cannot be safely narrowed below the full
/// workspace root, causing certification to fall back to the coarse workspace read list.
fn resolve_rerun_path<'a>(raw: &str, ws_real: &str, pkg_rel: &str, out_dir: &str, alloc: Alloc<'a>) -> RerunTarget<'a> {
    if raw.is_empty() {
        return RerunTarget::Escape;
    }
    if raw.starts_with('/') {
        if strip_dir_prefix(raw, out_dir).is_some() {
            return RerunTarget::OutDir;
        }
        if let Some(rest) = strip_dir_prefix(raw, ws_real) {
            return normalize_under_workspace("", rest, alloc);
        }
        if let Some(rest) = strip_dir_prefix(raw, "/workspace") {
            return normalize_under_workspace("", rest, alloc);
        }
        return RerunTarget::Escape;
    }
    normalize_under_workspace(pkg_rel, raw, alloc)
}

fn covers_package(rel: &str, pkg_rel: &str) -> bool {
    if pkg_rel.is_empty() {
        return !rel.is_empty();
    }
    rel == pkg_rel || strip_dir_prefix(rel, pkg_rel).is_some()
}

fn join_rel<'a>(base: &str, sub: &str, alloc: Alloc<'a>) -> AString<'a> {
    if base.is_empty() {
        OwnString::from_str_in(sub, alloc)
    } else if sub.is_empty() {
        OwnString::from_str_in(base, alloc)
    } else {
        blaze_own::format_in!(alloc, "{base}/{sub}")
    }
}

fn cleanup_cert_dir(dir: &str) {
    if let Ok(entries) = listed_under(dir) {
        for entry in entries {
            let _ = remove(dir, &entry.name);
        }
    }
}

pub struct CertifyInput<'a, 's> {
    pub tree: &'s Tree,
    pub ws_real: &'s str,
    pub pkg_real: &'s str,
    pub out_dir: &'s str,
    pub work: &'s str,
    pub key_hex: &'s str,
    pub package_label: &'s str,
    pub run: &'s NativeScript<'s>,
    pub laid_folders: &'s [&'s str],
    pub shim: Option<&'s str>,
    pub pins: Option<&'s crate::spawn_route::FactPins>,
    /// The run's keyed answers (`rustc`, `cargo`, D235): its host and probe table.
    pub host: &'s str,
    pub table: Table<'s>,
    pub ran: &'s NativeScriptRun<'a>,
    pub asked: &'s native_facts::Asked,
}

/// Certifies a narrow, exact read set for a native workspace-member build script by re-running it
/// under stricter OS confinement (Seatbelt literal file rules / Landlock) and verifying identical
/// outputs, headers, and fact queries. Returns `None` on any mismatch or edge case so the caller
/// falls back to the coarse whole-workspace read list (100% sound).
pub fn certify_member_reads<'a>(
    input: CertifyInput<'a, '_>,
    alloc: Alloc<'a>,
) -> Option<AVec<'a, (&'static str, AString<'a>, Option<ContentId>)>> {
    if input.ran.headers_read != 0 || !input.run.host_tools.is_empty() || !input.ran.outputs.errors.is_empty() {
        return None;
    }
    let pkg_rel = strip_dir_prefix(input.pkg_real, input.ws_real)?;
    let mut cert_guard = RunWorkGuard::new(input.work, alloc);
    let cert_key = match input.run.jobs {
        Some(jobs) => {
            let (cmd_id, seq) = jobs.next_run_id();
            blaze_own::format_in!(alloc, "{}-cert-{cmd_id}-{seq}", input.key_hex)
        }
        None => blaze_own::format_in!(alloc, "{}-cert", input.key_hex),
    };
    let cert_out_rel = blaze_own::format_in!(alloc, "out/{}", cert_key.as_str());
    let cert_out_dir = fresh_folder(input.work, cert_out_rel.as_str(), &[], input.package_label, alloc).ok()?;
    cert_guard.push_dir(cert_out_rel);
    let cert_facts = match input.shim {
        Some(shim) => {
            let f = native_facts::prepare(shim, input.work, cert_key.as_str(), input.pins, input.host, &input.table, input.run.host_tools, alloc).ok()?;
            cert_guard.push_dir(blaze_own::format_in!(alloc, "facts/{}", cert_key.as_str()));
            cert_guard.push_file(blaze_own::format_in!(alloc, "facts/{}.lock", cert_key.as_str()));
            Some(f)
        }
        None => None,
    };

    if !input.ran.rerun_if_changed.is_empty() {
        let mut candidates: AVec<'a, AString<'a>> = Vec::new_in(alloc);
        for raw in input.ran.rerun_if_changed.iter() {
            match resolve_rerun_path(raw.as_str(), input.ws_real, pkg_rel, input.out_dir, alloc) {
                RerunTarget::OutDir => {}
                RerunTarget::WorkspaceRoot | RerunTarget::Escape => {
                    cleanup_cert_dir(&cert_out_dir);
                    return None;
                }
                RerunTarget::WorkspaceRel(rel) => candidates.push(rel),
            }
        }
        candidates.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
        candidates.dedup_by(|a, b| a.as_str() == b.as_str());

        let mut confined_files: AVec<'a, AString<'a>> = Vec::new_in(alloc);
        let mut granted_dirs: AVec<'a, AString<'a>> = Vec::new_in(alloc);
        let mut granted_dir_rels: AVec<'a, AString<'a>> = Vec::new_in(alloc);
        let mut specs: AVec<'a, (&'static str, AString<'a>, Option<ContentId>)> = Vec::new_in(alloc);

        for rel in candidates.iter() {
            let rel_str = rel.as_str();
            match TreeRead::File.answer(input.tree, rel_str) {
                Err(_) => {
                    cleanup_cert_dir(&cert_out_dir);
                    return None;
                }
                Ok(None) => {
                    specs.push(("file:", OwnString::from_str_in(rel_str, alloc), None));
                }
                Ok(Some(digest)) if digest == NOT_A_FILE => {
                    if !input.tree.is_direct(rel_str) {
                        cleanup_cert_dir(&cert_out_dir);
                        return None;
                    }
                    let listing = TreeRead::Listing.answer(input.tree, rel_str).ok()?;
                    specs.push(("dir:", OwnString::from_str_in(rel_str, alloc), listing));
                    let full_dir = blaze_own::format_in!(alloc, "{}/{rel_str}", input.ws_real);
                    let (sub_dirs, sub_files) = walk_tree(full_dir.as_str(), alloc)?;
                    for sub in sub_dirs.iter() {
                        let sub_rel = join_rel(rel_str, sub.as_str(), alloc);
                        if !input.tree.is_direct(sub_rel.as_str()) {
                            cleanup_cert_dir(&cert_out_dir);
                            return None;
                        }
                        let sub_listing = TreeRead::Listing.answer(input.tree, sub_rel.as_str()).ok()?;
                        specs.push(("dir:", sub_rel, sub_listing));
                    }
                    for file in sub_files.iter() {
                        let file_rel = join_rel(rel_str, file.as_str(), alloc);
                        if !input.tree.is_direct(file_rel.as_str()) {
                            cleanup_cert_dir(&cert_out_dir);
                            return None;
                        }
                        let file_digest = TreeRead::File.answer(input.tree, file_rel.as_str()).ok()?;
                        specs.push(("file:", file_rel, file_digest));
                    }
                    granted_dirs.push(full_dir);
                    granted_dir_rels.push(OwnString::from_str_in(rel_str, alloc));
                }
                Ok(Some(digest)) => {
                    if !input.tree.is_direct(rel_str) {
                        cleanup_cert_dir(&cert_out_dir);
                        return None;
                    }
                    confined_files.push(OwnString::from_str_in(rel_str, alloc));
                    specs.push(("file:", OwnString::from_str_in(rel_str, alloc), Some(digest)));
                }
            }
        }

        // Ensure `c.package` (the child's cwd) gets ancestor `file-read-metadata` in the SBPL
        // profile by anchoring at least one existing direct file or directory under `pkg_rel`.
        let has_cwd_anchor = confined_files.iter().any(|f| covers_package(f.as_str(), pkg_rel))
            || granted_dir_rels.iter().any(|d| covers_package(d.as_str(), pkg_rel));
        if !has_cwd_anchor {
            let mut anchored = false;
            for name in ["build.rs", "Cargo.toml"] {
                let anchor = join_rel(pkg_rel, name, alloc);
                if input.tree.is_direct(anchor.as_str()) {
                    if let Ok(Some(digest)) = TreeRead::File.answer(input.tree, anchor.as_str()) {
                        if digest != NOT_A_FILE {
                            confined_files.push(OwnString::from_str_in(anchor.as_str(), alloc));
                            specs.push(("file:", anchor, Some(digest)));
                            anchored = true;
                            break;
                        }
                    }
                }
            }
            if !anchored {
                cleanup_cert_dir(&cert_out_dir);
                return None;
            }
        }

        confined_files.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
        confined_files.dedup_by(|a, b| a.as_str() == b.as_str());
        let mut confined_refs: AVec<'a, &str> = Vec::new_in(alloc);
        for f in confined_files.iter() {
            confined_refs.push(f.as_str());
        }
        let mut cert_reads: AVec<'a, &str> = Vec::new_in(alloc);
        cert_reads.extend_from_slice(input.laid_folders);
        for dir in granted_dirs.iter() {
            cert_reads.push(dir.as_str());
        }

        let cert_run = NativeScript {
            c: CInputs { out_dir: &cert_out_dir, ..input.run.c },
            reads: &cert_reads,
            facts: cert_facts.as_ref(),
            confined: Some(ConfinedFiles { workspace: input.ws_real, files: &confined_refs }),
            ..*input.run
        };
        let cert_res = run_script(&cert_run, alloc);
        cleanup_cert_dir(&cert_out_dir);
        let cert = cert_res.ok()?;
        if let Some(ref cf) = cert_facts {
            let cert_asked = native_facts::reads(cf, input.pins, alloc).ok()?;
            if !cert_asked.refused.is_empty() || cert_asked.reads != input.asked.reads {
                return None;
            }
        }
        if cert.headers_read != 0 || cert.headers != input.ran.headers || cert.outputs != input.ran.outputs {
            return None;
        }

        specs.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.as_str().cmp(b.1.as_str())));
        specs.dedup_by(|a, b| a.0 == b.0 && a.1.as_str() == b.1.as_str());
        return Some(specs);
    }

    // No `rerun-if-changed` emitted: for a member below the workspace root, try certifying with
    // ONLY `c.package` granted (not the whole workspace). If certified, record directory listings
    // and file digests under `pkg_rel` only, so edits in other crates never wake this script.
    if !pkg_rel.is_empty() && input.tree.is_direct(pkg_rel) {
        let cert_run = NativeScript {
            c: CInputs { out_dir: &cert_out_dir, ..input.run.c },
            reads: input.laid_folders,
            facts: cert_facts.as_ref(),
            confined: None,
            ..*input.run
        };
        let cert_res = run_script(&cert_run, alloc);
        cleanup_cert_dir(&cert_out_dir);
        let cert = cert_res.ok()?;
        if let Some(ref cf) = cert_facts {
            let cert_asked = native_facts::reads(cf, input.pins, alloc).ok()?;
            if !cert_asked.refused.is_empty() || cert_asked.reads != input.asked.reads {
                return None;
            }
        }
        if cert.headers_read != 0 || cert.headers != input.ran.headers || cert.outputs != input.ran.outputs {
            return None;
        }
        let pkg_listing = TreeRead::Listing.answer(input.tree, pkg_rel).ok()?;
        let (sub_dirs, sub_files) = walk_tree(input.pkg_real, alloc)?;
        let mut out = Vec::with_capacity_in(1 + sub_dirs.len() + sub_files.len(), alloc);
        out.push(("dir:", OwnString::from_str_in(pkg_rel, alloc), pkg_listing));
        for sub in sub_dirs.iter() {
            let sub_rel = join_rel(pkg_rel, sub.as_str(), alloc);
            if !input.tree.is_direct(sub_rel.as_str()) {
                return None;
            }
            let listing = TreeRead::Listing.answer(input.tree, sub_rel.as_str()).ok()?;
            out.push(("dir:", sub_rel, listing));
        }
        for file in sub_files.iter() {
            let file_rel = join_rel(pkg_rel, file.as_str(), alloc);
            if !input.tree.is_direct(file_rel.as_str()) {
                return None;
            }
            let digest = TreeRead::File.answer(input.tree, file_rel.as_str()).ok()?;
            out.push(("file:", file_rel, digest));
        }
        return Some(out);
    }

    cleanup_cert_dir(&cert_out_dir);
    None
}

#[cfg(test)]
mod tests {
    use blaze_build_script::{
        env::{Given, PackageFacts},
        key::{self, CMode, KeyInputs, RunLimits},
        native::Runner,
        probe::Table,
    };
    use blaze_manifest::lock::LockId;
    use blaze_own::{AVec, Vec};
    use blaze_unit_graph::{CfgAtom, Resolver, Text, Unit, UnitDep, UnitGraph, UnitId, UnitKind};
    use edition::PackageEdition;

    use super::{NativeKeyParts, changed_at, copy_changed, placed, runner_key, sdk_version};

    /// D236: a run may add files to its private copy of a package; one that changes or removes a
    /// file the package came with is refused, naming the file. A rewrite of the same bytes is no
    /// change.
    #[test]
    fn a_private_copy_refuses_only_a_change_to_the_packages_own_files() {
        let dir = std::env::temp_dir().join(format!("blaze-private-copy-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let folder = dir.to_str().unwrap();
        let files = [("Cargo.toml".to_owned(), b"[package]".to_vec()), ("src/lib.rs".to_owned(), b"pub fn f() {}".to_vec())];
        for (name, bytes) in &files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let laid_at = changed_at(folder).unwrap();
        assert_eq!(copy_changed(folder, &files, laid_at), None);
        std::fs::write(dir.join("src/generated.rs"), "").unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(copy_changed(folder, &files, laid_at), None);
        std::fs::write(dir.join("src/lib.rs"), "pub fn g() {}").unwrap();
        assert!(copy_changed(folder, &files, laid_at).is_some_and(|why| why.contains("`src/lib.rs`")));
        std::fs::write(dir.join("src/lib.rs"), "pub fn f() {}").unwrap();
        std::fs::remove_file(dir.join("Cargo.toml")).unwrap();
        assert!(copy_changed(folder, &files, laid_at).is_some_and(|why| why.contains("`Cargo.toml`")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn t(s: &str) -> Text<'static> {
        Text::from_str_in(s, blaze_own::testing::heap().alloc())
    }

    fn unit(name: &str, kind: UnitKind<'static>, deps: &[u32], build_script: Option<u32>) -> Unit<'static> {
        let mut d = AVec::new_in(blaze_own::testing::heap().alloc());
        for u in deps {
            d.push(UnitDep { name: t("dep"), unit: UnitId(*u) });
        }
        Unit {
            package: LockId(0),
            name: t(name),
            version: t("1.0.0"),
            kind,
            for_host: true,
            feature_side: blaze_unit_graph::HostFeatureSide::Target,
            edition: PackageEdition::of_manifest("2021").expect("an edition"),
            crate_name: t(name),
            root: t("build.rs"),
            features: AVec::new_in(blaze_own::testing::heap().alloc()),
            cfg: AVec::new_in(blaze_own::testing::heap().alloc()),
            deps: d,
            build_script: build_script.map(UnitId),
            links: None,
        }
    }

    /// The real path's choice (D235): zstd-sys's script, whose closure holds `cc`, runs native
    /// naming `cc`; a script whose closure holds only `autocfg` runs native naming itself. A
    /// native run's key differs from a wasm run's of the same module, so a record of one runner
    /// never answers the other. Prints "placed: zstd-sys Native { because: UnitId(1) }, pure
    /// Native { because: UnitId(2) }".
    #[test]
    fn script_unit_places_every_script_native_and_keys_runners_apart() {
        let alloc = blaze_own::testing::heap().alloc();
        let mut units = AVec::new_in(alloc);
        units.push(unit("zstd-sys", UnitKind::BuildScript, &[1], None)); // 0
        units.push(unit("cc", UnitKind::Lib, &[], None)); // 1
        units.push(unit("pure", UnitKind::BuildScript, &[3], None)); // 2
        units.push(unit("autocfg", UnitKind::Lib, &[], None)); // 3
        units.push(unit("zstd-sys", UnitKind::Lib, &[], Some(0))); // 4
        units.push(unit("pure", UnitKind::Lib, &[], Some(2))); // 5
        let graph = UnitGraph { units, resolver: Resolver::V3, meta: AVec::new_in(alloc), left_out: AVec::new_in(alloc) };

        let native = placed(&graph, UnitId(0), alloc);
        let pure = placed(&graph, UnitId(2), alloc);
        bstd::test::assert_eq!(native == Runner::Native { because: UnitId(1) }, true, "cc in the closure is named");
        bstd::test::assert_eq!(pure == Runner::Native { because: UnitId(2) }, true, "a pure-Rust script names itself");
        let wasm = Runner::Wasm;

        let cfg = [CfgAtom::flag("unix", alloc)];
        let given = Given {
            package: PackageFacts { name: "zstd-sys", version: "1.0.0", ..PackageFacts::default() },
            seen: blaze_expand::seen::SeenRoot::Package,
            features: &[],
            target_cfg: &cfg,
            target: "aarch64-apple-darwin",
            host: "aarch64-apple-darwin",
            deps: &[],
        };
        let env = blaze_build_script::env(&given, alloc);
        let parts = NativeKeyParts { compiler: [4; 32], target: "aarch64-apple-darwin", sysroot: "macos-sdk 27.2", host_tools: &[] };
        let key_of = |runner: Runner| {
            let inputs = KeyInputs {
                module: [1; 32],
                env: &env,
                answers: Table::EMPTY.id(),
                c_mode: CMode::Built,
                limits: RunLimits::STANDARD,
                runner: runner_key(runner, &parts),
            };
            key::base(&inputs, &mut Vec::new_in(blaze_own::testing::heap().alloc()))
        };
        bstd::test::assert_ne!(key_of(native), key_of(wasm), "a native and a wasm run of one module are keyed apart");
        println!("placed: zstd-sys {native:?}, pure {pure:?}");
    }

    /// turso 2026-11-21: turso_sdk_kit's script holds bindgen -> clang-sys -> libloading: its
    /// cause is bindgen, the least toolchain-class unit. TWIN: pg_query, whose closure also
    /// holds cc. CONTROL: a script with cc alone names cc.
    #[test]
    fn a_native_script_names_its_least_toolchain_crate() {
        let alloc = blaze_own::testing::heap().alloc();
        let mut units = AVec::new_in(alloc);
        units.push(unit("turso_sdk_kit", UnitKind::BuildScript, &[1], None)); // 0
        units.push(unit("bindgen", UnitKind::Lib, &[2], None)); // 1
        units.push(unit("clang-sys", UnitKind::Lib, &[3], None)); // 2
        units.push(unit("libloading", UnitKind::Lib, &[], None)); // 3
        units.push(unit("pg_query", UnitKind::BuildScript, &[1, 5], None)); // 4
        units.push(unit("cc", UnitKind::Lib, &[], None)); // 5
        units.push(unit("spawns_only", UnitKind::BuildScript, &[5], None)); // 6
        let graph = UnitGraph { units, resolver: Resolver::V3, meta: AVec::new_in(alloc), left_out: AVec::new_in(alloc) };
        bstd::test::assert_eq!(placed(&graph, UnitId(0), alloc) == Runner::Native { because: UnitId(1) }, true, "turso_sdk_kit names bindgen");
        bstd::test::assert_eq!(placed(&graph, UnitId(4), alloc) == Runner::Native { because: UnitId(1) }, true, "pg_query names bindgen");
        bstd::test::assert_eq!(placed(&graph, UnitId(6), alloc) == Runner::Native { because: UnitId(5) }, true, "CONTROL: cc alone names cc");
    }

    /// The SDK's version is read with or without spaces around the colon, and refused when
    /// absent.
    #[test]
    fn the_sdk_version_is_read_from_its_settings() {
        assert_eq!(sdk_version(r#"{"CanonicalName":"macosx27.2","Version":"27.2"}"#), Some("27.2"));
        assert_eq!(sdk_version("{\n  \"Version\" : \"15.0\",\n}"), Some("15.0"));
        assert_eq!(sdk_version(r#"{"CanonicalName":"macosx"}"#), None);
    }

    #[test]
    fn rerun_if_changed_path_resolution_handles_member_root_and_escapes() {
        let alloc = blaze_own::testing::heap().alloc();
        let ws = "/repo";
        let pkg = "crates/chainspec";
        let out = "/work/out/abc";
        let resolved = |raw: &str| super::resolve_rerun_path(raw, ws, pkg, out, alloc);
        assert_eq!(resolved("build.rs"), super::RerunTarget::WorkspaceRel(super::OwnString::from_str_in("crates/chainspec/build.rs", alloc)));
        assert_eq!(resolved("src/zone_verifier/pcrs.json"), super::RerunTarget::WorkspaceRel(super::OwnString::from_str_in("crates/chainspec/src/zone_verifier/pcrs.json", alloc)));
        assert_eq!(resolved("../../mainnet-network-identity.json"), super::RerunTarget::WorkspaceRel(super::OwnString::from_str_in("mainnet-network-identity.json", alloc)));
        assert_eq!(resolved("/repo/mainnet-network-identity.json"), super::RerunTarget::WorkspaceRel(super::OwnString::from_str_in("mainnet-network-identity.json", alloc)));
        assert_eq!(resolved("/workspace/crates/chainspec/build.rs"), super::RerunTarget::WorkspaceRel(super::OwnString::from_str_in("crates/chainspec/build.rs", alloc)));
        assert_eq!(resolved("/work/out/abc/gen.rs"), super::RerunTarget::OutDir);
        assert_eq!(resolved("/repo"), super::RerunTarget::WorkspaceRoot);
        assert_eq!(resolved("../.."), super::RerunTarget::WorkspaceRoot);
        assert_eq!(resolved("../../../outside.txt"), super::RerunTarget::Escape);
        assert_eq!(resolved("/etc/passwd"), super::RerunTarget::Escape);
        assert_eq!(resolved(""), super::RerunTarget::Escape);
    }
}
