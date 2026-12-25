//! The compiler a script spawns, answered by blaze inside the sandbox (rule 1: never the real
//! rustc). A script is told `RUSTC=rustc`; the runner's process host hands each spawn here.
//!
//! - `rustc --version`, `-V`, `-vV`, `-Vv` (evm2), `--version --verbose` (either order), `-V -v`: the pinned
//!   nightly's text, `host:` the build's host. Every version probe of tempo's scripts is one of
//!   these.
//! - A try-compile (a snippet given by file or stdin, with `--emit`, `--crate-type` and the
//!   like): read by [`crate::probe_ask::classify`], keyed by what its verdict depends on
//!   ([`crate::probe_ask::Compile::key`]) and answered by [`crate::probe_ask::answer`]: decided
//!   by blaze from the snippet where it can, else by a table of answers for the pinned nightly
//!   ([`Table`]). A probe neither answers is the runtime's `CannotAnswerYet`, which fails that
//!   one script naming the probe.
//! - `cargo -V` (`--version`, `version`): the pinned nightly's cargo line ([`blaze_pins::CARGO_V`]),
//!   a fact of the pin keyed with the rustc text ([`answers_id`]); any other cargo command is
//!   routed like any other program.
//! - Any other program (a C compiler, `git`, `cmake`, `pkg-config`) is routed by the runner
//!   (blaze-proc-macro `spawn_route`): answered by the C mode or refused. A spawn is never
//!   answered with an error the script could swallow: a version probe that fails is taken by
//!   most scripts as "an old compiler" (`.output().ok()?`).

#![blaze::sans_io]

use blaze_ids::{ContentId, Hasher};
use blaze_own::{AString, Alloc, String};

use blaze_pins::{CARGO_V, COMMIT_DATE, COMMIT_HASH, RELEASE, RUSTC_LLVM, RUSTC_V};

use crate::probe_ask::{Ask, classify};

// The version answers are the pin's facts (pins/rust.txt and the recorded `rustc -vV` in
// pins/answers/rustc.json, read at compile time by blaze-pins): what `rustc -V` and `cargo -V`
// print, the commit and release, and the `LLVM version:` portable-atomic reads. A script that
// asks the toolchain's cargo for its version (codspeed) is told `CARGO_V`, a fact of the pin,
// never a program run.

/// Whether a spawn of `cargo` with `args` is a version question the pin answers: `-V`,
/// `--version` or the `version` command, alone. `-vV` and `version --verbose` print the
/// host's libgit2, curl and OS lines, which are no fact of the pin: not answered here.
pub fn is_cargo_version(program: &str, args: &[&str]) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    name == "cargo" && matches!(args, ["-V"] | ["--version"] | ["version"])
}

/// The text `cargo -V` prints.
pub fn cargo_version<'a>(alloc: Alloc<'a>) -> AString<'a> {
    let mut out = String::from_str_in(CARGO_V, alloc);
    out.push('\n');
    out
}

/// The programs of a C toolchain a script spawns through `cc`, `cmake` or by hand: answered
/// by the C mode ([`crate::key::CMode`]), never refused, never run in `check`.
pub const C_TOOLS: &[&str] = &[
    "ar", "as", "c++", "cc", "clang", "clang++", "cmake", "cpp", "g++", "gcc", "ld", "llvm-ar", "nasm", "pkg-config", "ranlib", "xcrun",
];

/// Whether `program` (a path or a name) is a C toolchain program.
pub fn is_c_tool(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    C_TOOLS.contains(&name)
}

/// Native tools other than the C toolchain that make a script's native code or its inputs
/// (`perl` for sha3-asm's assembly, `make` after a `configure`): deferred in `check` like the C
/// toolchain (D53), refused in a build until they run as sandboxed tools.
pub const NATIVE_TOOLS: &[&str] = &["gmake", "make", "perl"];

/// Whether the spawn of `program` with `args` is one `check` defers: a C toolchain program, a
/// [`NATIVE_TOOLS`] one, or a shell running a `configure` script (tikv-jemalloc-sys).
pub fn is_deferred_tool(program: &str, args: &[&str]) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    (is_c_tool(name) && !crate::c_tasks_probe::is_probe(program, args))
        || NATIVE_TOOLS.contains(&name)
        || (matches!(name, "sh" | "bash") && args.first().is_some_and(|script| script.rsplit('/').next() == Some("configure")))
}

/// The text `rustc` prints for a version request.
pub fn version<'a>(verbose: bool, host: &str, alloc: Alloc<'a>) -> AString<'a> {
    let mut out = String::from_str_in(RUSTC_V, alloc);
    out.push('\n');
    if verbose {
        for (key, value) in [
            ("binary", "rustc"),
            ("commit-hash", COMMIT_HASH),
            ("commit-date", COMMIT_DATE),
            ("host", host),
            ("release", RELEASE),
            ("LLVM version", RUSTC_LLVM),
        ] {
            out.push_str(key);
            out.push_str(": ");
            out.push_str(value);
            out.push('\n');
        }
    }
    out
}

/// Why [`print_cfg`] or [`print_target_features`] has no answer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PrintError {
    /// The pinned answers are not JSON the reader takes, at byte `at`.
    Json { at: usize },
    /// The pinned answers hold no `targets.<triple>` for the target asked.
    NoTarget,
    /// The target's row lacks `cfg`, `nightly_cfg` or `panic`, or one is not of its form.
    Row,
    /// The target's row holds no `target_features` text.
    NoFeatureList,
}

impl PrintError {
    /// Why, in words.
    pub fn what(self) -> &'static str {
        match self {
            PrintError::Json { .. } => "pins/answers/rustc.json is not JSON the reader takes",
            PrintError::NoTarget => "pins/answers/rustc.json has no row for this target (harness/answers.py `TARGETS`)",
            PrintError::Row => "the target's row in pins/answers/rustc.json lacks `cfg`, `nightly_cfg` or `panic`, or one is not a list of texts or a text",
            PrintError::NoFeatureList => "the target's row in pins/answers/rustc.json has no `target_features` (harness/answers.py `FEATURE_LISTS`)",
        }
    }
}

/// The release the pinned nightly acts as for a child: a nightly, or a stable release when the
/// child's environment holds `RUSTC_BOOTSTRAP=-1` ([`STABLE_BOOTSTRAP`]); any other value of
/// the variable leaves a nightly a nightly.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Release {
    Nightly,
    Stable,
}

/// The variable whose value [`STABLE_BOOTSTRAP`] makes the pinned nightly act as a stable release.
pub const BOOTSTRAP_VAR: &str = "RUSTC_BOOTSTRAP";
/// The value of [`BOOTSTRAP_VAR`] that makes a nightly rustc act as a stable one.
pub const STABLE_BOOTSTRAP: &str = "-1";

/// What the pinned rustc prints for `rustc --print cfg --target <target>` with no other flag,
/// from its recorded answers (`json`: [`blaze_pins::ANSWERS_JSON`]), one cfg a line,
/// sorted: the target's `cfg`, its `nightly_cfg` on a [`Release::Nightly`] (a nightly made
/// stable prints no nightly-only cfg), `panic="<its default>"`, and the cfgs harness/answers.py
/// leaves for blaze to add (`GIVEN`): the dev profile's `debug_assertions` with no flag, and on a
/// nightly `overflow_checks` and `ub_checks`. Checked against the pinned rustc on five targets
/// on 2026-12-08 (the test quotes x86_64-unknown-linux-gnu's).
pub fn print_cfg<'a>(json: &str, target: &str, release: Release, alloc: Alloc<'a>) -> Result<AString<'a>, PrintError> {
    use blaze_json::{Event, Limits, Reader};
    let stable = release == Release::Stable;
    let json_error = |e: blaze_json::Error| PrintError::Json { at: e.at };
    let mut reader = Reader::new_in(json.as_bytes(), Limits::SHIPPED, alloc).map_err(json_error)?;
    let mut lines: blaze_own::AVec<'a, AString<'a>> = blaze_own::Vec::new_in(alloc);
    let mut panic: Option<AString<'a>> = None;
    let (mut found, mut lists) = (false, 0u8);
    // The key open at each depth (1: the top map's, 2: `targets`', 3: the row's).
    let mut keys: [Option<blaze_json::Str<'_>>; 4] = [None; 4];
    fn open(keys: &[Option<blaze_json::Str<'_>>; 4], depth: usize, name: &str) -> bool {
        keys.get(depth).copied().flatten().and_then(|key| key.as_plain()) == Some(name)
    }
    while let Some(item) = reader.next().map_err(json_error)? {
        let depth = reader.depth();
        if let Event::Key(key) = item.event
            && let Some(slot) = keys.get_mut(depth)
        {
            *slot = Some(key);
            for deeper in keys.iter_mut().skip(depth + 1) {
                *deeper = None;
            }
        }
        let at = |d: usize, name: &str| open(&keys, d, name);
        match item.event {
            Event::Key(_) if depth == 2 && at(1, "targets") && at(2, target) => found = true,
            Event::StartList if depth == 4 && at(1, "targets") && at(2, target) && (at(3, "cfg") || at(3, "nightly_cfg")) => lists += 1,
            Event::Text(text) if depth == 4 && at(1, "targets") && at(2, target) && (at(3, "cfg") || (at(3, "nightly_cfg") && !stable)) => {
                let mut line = String::new_in(alloc);
                text.decode_into(&mut line);
                lines.push(line);
            }
            Event::Text(text) if depth == 3 && at(1, "targets") && at(2, target) && at(3, "panic") => {
                let mut line = String::from_str_in("panic=\"", alloc);
                text.decode_into(&mut line);
                line.push('"');
                panic = Some(line);
            }
            _ => {}
        }
    }
    if !found {
        return Err(PrintError::NoTarget);
    }
    let Some(panic) = panic else { return Err(PrintError::Row) };
    if lists != 2 {
        return Err(PrintError::Row);
    }
    lines.push(panic);
    let given: &[&str] = if stable { &["debug_assertions"] } else { &["debug_assertions", "overflow_checks", "ub_checks"] };
    lines.extend(given.iter().map(|cfg| String::from_str_in(cfg, alloc)));
    lines.sort_unstable();
    let mut out = String::new_in(alloc);
    for line in lines.iter() {
        out.push_str(line.as_str());
        out.push('\n');
    }
    Ok(out)
}

/// What the pinned rustc prints for `rustc --print target-features --target <target>`: its
/// recorded text whole (`json`: [`blaze_pins::ANSWERS_JSON`], `targets.<target>.target_features`),
/// the same for a nightly made stable (compared 2026-12-25).
pub fn print_target_features<'a>(json: &str, target: &str, alloc: Alloc<'a>) -> Result<AString<'a>, PrintError> {
    use blaze_json::{Event, Limits, Reader};
    let json_error = |e: blaze_json::Error| PrintError::Json { at: e.at };
    let mut reader = Reader::new_in(json.as_bytes(), Limits::SHIPPED, alloc).map_err(json_error)?;
    // Whether the key open at each depth (1: the top map's, 2: `targets`', 3: the row's) is
    // that of the text asked.
    let wanted = ["targets", target, "target_features"];
    let mut open = [false; 3];
    let mut found = false;
    while let Some(item) = reader.next().map_err(json_error)? {
        match item.event {
            Event::Key(key) => {
                let Some(level) = reader.depth().checked_sub(1) else { continue };
                if let (Some(slot), Some(&name)) = (open.get_mut(level), wanted.get(level)) {
                    *slot = key.as_plain() == Some(name);
                    open.iter_mut().skip(level + 1).for_each(|deeper| *deeper = false);
                    found |= level == 1 && open == [true, true, false];
                }
            }
            Event::Text(text) if reader.depth() == 3 && open == [true; 3] => {
                let mut out = String::new_in(alloc);
                text.decode_into(&mut out);
                return Ok(out);
            }
            _ => {}
        }
    }
    Err(if found { PrintError::NoFeatureList } else { PrintError::NoTarget })
}

/// One answer of the table: did the pinned nightly accept the snippet.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub key: ContentId,
    pub accepted: bool,
}

/// One try-compile tempo's scripts make, answered for the pinned nightly by reading, with the
/// reason it is true for this compiler. Never by running rustc (rule 1).
#[derive(Clone, Copy, Debug)]
pub struct Known {
    /// The script and the question, for people.
    pub probe: &'static str,
    /// The arguments its verdict depends on, as the script gives them, without the input, the
    /// output paths and `--target`: the row is keyed for the target it is made for
    /// ([`pinned_rows`]), so its reason must hold for any target that ships [`Known::needs`].
    pub args: &'static [&'static str],
    pub snippet: &'static str,
    pub accepted: bool,
    pub why: &'static str,
    /// The toolchain crates the reason rests on (`core`, `std`, `proc_macro`): the row is made
    /// for a target only when its sysroot holds each.
    pub needs: &'static [&'static str],
}

/// The table's rows for `target`, sorted by key: each known probe's key as
/// [`crate::probe_ask::Compile::key`] makes it for a probe of `target` with its arguments.
///
/// Panics when a row's arguments are not a try-compile: they are fixed text, each row read by
/// `pinned_rows_read_as_try_compiles` (tests.rs).
pub fn pinned_rows<'a>(target: &str, known: &[Known], alloc: Alloc<'a>) -> blaze_own::AVec<'a, Row> {
    let mut rows = blaze_own::Vec::with_capacity_in(known.len(), alloc.clone());
    for k in known {
        let mut args = blaze_own::Vec::with_capacity_in(k.args.len() + 1, alloc.clone());
        args.extend_from_slice(k.args);
        args.push("-");
        let key = match classify(&args, alloc.clone()) {
            Ok(Ask::Compile(compile)) => compile.key(target, k.snippet.as_bytes()),
            other => panic!("the pinned probe `{}` is not a try-compile: {other:?}", k.probe),
        };
        rows.push(Row { key, accepted: k.accepted });
    }
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    rows
}

/// The answers for the pinned nightly, sorted by key: [`pinned_rows`] of the known probes and
/// the [`crate::probe_ask::ships_key`] facts of the side's sysroot. A try-compile neither blaze
/// nor a row answers is the runtime's `CannotAnswerYet`.
#[derive(Clone, Copy, Debug)]
pub struct Table<'t> {
    pub rows: &'t [Row],
}

impl Table<'_> {
    pub const EMPTY: Table<'static> = Table { rows: &[] };

    pub fn answer(&self, key: &ContentId) -> Option<bool> {
        self.rows.binary_search_by(|row| row.key.cmp(key)).ok().map(|at| self.rows[at].accepted)
    }

    /// What the base key holds of the answers: the version text and the rows.
    pub fn id(&self) -> ContentId {
        answers_id(self)
    }
}

/// The identity of everything a spawn can be answered with.
pub fn answers_id(table: &Table<'_>) -> ContentId {
    let mut hasher = Hasher::new("blaze v2 build-script answers 4");
    hasher.part(RUSTC_V.as_bytes()).part(COMMIT_HASH.as_bytes()).part(RUSTC_LLVM.as_bytes()).part(CARGO_V.as_bytes());
    // What [`print_cfg`] and [`print_target_features`] answer from.
    hasher.part(blaze_pins::ANSWERS_JSON.as_bytes());
    hasher.part(crate::probe_ask::DECIDER.as_bytes());
    for row in table.rows {
        hasher.id(&row.key).update(&[u8::from(row.accepted)]);
    }
    hasher.finish()
}
