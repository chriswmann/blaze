//! Which packages of a host build script's closure its code names the folder of (D238).
//!
//! A script compiled to run on the host is given, for `env!("CARGO_MANIFEST_DIR")` in each of
//! its crates, the folder at that package's slot (blaze-expand `seen.rs` [`ScriptSlot`]). The
//! compile records the slots whose text its code was given in the module's `roots` file
//! ([`written`]); the run opens exactly those packages' folders ([`asked`]). One function numbers
//! the slots for both ([`packages`]), from the closure's names and versions alone, so one
//! module's slots are the same in every workspace that compiles it.

use std::path::{Path, PathBuf};
use std::string::String;
use std::vec::Vec;

use blaze_expand::seen::ScriptSlot;
use blaze_manifest::lock::LockId;
use blaze_unit_graph::{UnitGraph, UnitId, UnitKind};

use crate::script_sandbox::{ScriptRoot, Tree};

/// The module record's file of the slots its code was given: `<slot> <name> <version>` a line,
/// slots ascending; empty for nearly every script.
pub const ROOTS_FILE: &str = "roots";

/// Why a script's slots could not be numbered, or read back from its module.
#[derive(Debug)]
pub enum SlotsError {
    /// The closure holds more packages than there are slots.
    TooMany { packages: usize },
    /// The module's `roots` file could not be read.
    Read { path: PathBuf, error: std::io::Error },
    /// A line of it is not one [`written`] makes.
    Line { path: PathBuf, line: String },
    /// A line names a package that is not at its slot in this graph's closure.
    Moved { path: PathBuf, line: String, now: Option<String> },
}

impl core::fmt::Display for SlotsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooMany { packages } => write!(f, "its closure holds {packages} packages, more than the {} a host script's process has slots for (D238)", ScriptSlot::MOST),
            Self::Read { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Line { path, line } => write!(f, "{}: `{line}` is not `<slot> <name> <version>`", path.display()),
            Self::Moved { path, line, now } => write!(f, "{}: `{line}` is not the package at that slot of the script's closure now ({})", path.display(), now.as_deref().unwrap_or("none")),
        }
    }
}

impl core::error::Error for SlotsError {}

/// The packages of build-script unit `script`'s closure, each at its slot: the script's own,
/// then every package it depends on by name, version and (two of one name and version) lock
/// entry. The closure is the one the compile walks: libraries and proc macros, and theirs.
pub fn packages(graph: &UnitGraph<'_>, script: UnitId) -> Result<Vec<LockId>, SlotsError> {
    let mut seen = vec![false; graph.units.len()];
    let mut stack = vec![script];
    let mut found: Vec<(&str, &str, LockId)> = Vec::new();
    let own = graph.units.get(script.index()).map(|unit| unit.package);
    while let Some(at) = stack.pop() {
        let (Some(unit), Some(seen)) = (graph.units.get(at.index()), seen.get_mut(at.index())) else { continue };
        if std::mem::replace(seen, true) {
            continue;
        }
        if Some(unit.package) != own {
            found.push((unit.name.as_str(), unit.version.as_str(), unit.package));
        }
        for dep in unit.deps.iter() {
            if graph.units.get(dep.unit.index()).is_some_and(|unit| matches!(unit.kind, UnitKind::Lib | UnitKind::ProcMacro)) {
                stack.push(dep.unit);
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    let packages: Vec<LockId> = own.into_iter().chain(found.into_iter().map(|(_, _, package)| package)).collect();
    if packages.len() > usize::from(ScriptSlot::MOST) {
        return Err(SlotsError::TooMany { packages: packages.len() });
    }
    Ok(packages)
}

/// `name version` of `package` in `graph`.
fn named(graph: &UnitGraph<'_>, package: LockId) -> Option<String> {
    graph.units.iter().find(|unit| unit.package == package).map(|unit| format!("{} {}", unit.name.as_str(), unit.version.as_str()))
}

/// The `roots` file of a module whose code was given the slots `given` (in any order, repeats
/// allowed) of `packages`.
pub fn written(graph: &UnitGraph<'_>, packages: &[LockId], given: &mut Vec<ScriptSlot>) -> String {
    given.sort_unstable();
    given.dedup();
    let mut out = String::new();
    for slot in given.iter() {
        if let Some(name) = packages.get(usize::from(slot.at())).and_then(|&package| named(graph, package)) {
            out.push_str(&format!("{} {name}\n", slot.at()));
        }
    }
    out
}

/// Whether `roots` (a module's `roots` file) names a package the script depends on: what that
/// package's folder holds is then an input of the run, though not one line of the module.
pub fn names_a_dependency(roots: &str) -> bool {
    roots.lines().any(|line| !line.starts_with("0 "))
}

/// The text of `module`'s `roots` file. A record of the native bootstrap builder has none: its
/// code was given no slot.
pub fn read(module: &Path) -> Result<String, SlotsError> {
    let path = module.join(ROOTS_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(SlotsError::Read { path, error }),
    }
}

/// The slots `module`'s code was given, each with its package in `graph`: the packages whose
/// folders a run of it opens.
pub fn asked(module: &Path, graph: &UnitGraph<'_>, script: UnitId) -> Result<Vec<(ScriptSlot, LockId)>, SlotsError> {
    let text = read(module)?;
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let packages = packages(graph, script)?;
    let mut out = Vec::new();
    for line in text.lines() {
        let path = || module.join(ROOTS_FILE);
        let parsed = line.split_once(' ').and_then(|(slot, name)| Some((ScriptSlot::new(slot.parse().ok()?)?, name)));
        let Some((slot, name)) = parsed else { return Err(SlotsError::Line { path: path(), line: line.to_owned() }) };
        let package = packages.get(usize::from(slot.at())).copied();
        let now = package.and_then(|package| named(graph, package));
        match package {
            Some(package) if now.as_deref() == Some(name) => out.push((slot, package)),
            _ => return Err(SlotsError::Moved { path: path(), line: line.to_owned(), now }),
        }
    }
    Ok(out)
}

/// The files of a package a script depends on, as the command found them.
#[derive(Clone, Debug)]
pub enum PackageAt {
    /// A path package's own folder, canonical: opened where it is.
    Folder(String),
    /// A fetched package's tree and its place in it: laid read-only for the run.
    Fetched { tree: Tree, root: ScriptRoot },
}

/// One package a run opens the folder of ([`asked`]), never the script's own.
#[derive(Clone, Debug)]
pub struct SlotPackage {
    pub slot: ScriptSlot,
    pub at: PackageAt,
}
