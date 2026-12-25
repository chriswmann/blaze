//! Version selection for a workspace that has no `Cargo.lock` (docs/v2/plan/design/lock-policy.md,
//! rule 2): which version of each package its manifests come to, by cargo's rules, and the lock
//! file that says so.
//!
//! ```text
//! World (the local packages) + Index (the registry's records held)
//!     --resolve_in--> Step::Need(names whose records are not held)   (hold them, ask again)
//!                     Step::Resolved(packages, edges) --lock_in--> Cargo.lock's text
//! ```
//!
//! The function is pure: each round starts afresh over the records held, so what it answers is a
//! function of the manifests and the records alone, whatever order the records came in.
//!
//! The rules, which are cargo's (its `core/resolver`):
//!
//! - One version of a package for each semver-compatible range, and one package for each `links`
//!   name, in the whole graph.
//! - The highest version a requirement admits is tried first; a yanked version never is, nor one
//!   whose index line this reader does not know. With [`World::rust`] given (the default from
//!   resolver 3), the versions it is too old for come after every other.
//! - The lock holds every target's packages, every feature of the members and the members' dev
//!   dependencies. A weak feature (`dep?/feature`) counts as a plain one here, as it does in
//!   cargo's lock; the features a unit is compiled with are blaze-unit-graph's.
//! - The dependency with the fewest candidates is settled first, so that a conflict is met early.
//!
//! The search goes back to the latest choice that a dead end depended on (conflict-directed
//! backjumping), where cargo keeps a cache of conflicts: it visits candidates in the same order,
//! so the first solution met is the same.

#![no_std]
#![feature(allocator_api, register_tool, custom_inner_attributes)]
#![register_tool(blaze)]
#![blaze::sans_io]
#![deny(blaze::sans_io_core)]
#![deny(blaze::std_use)]
#![deny(blaze::implicit_allocator)]
#![deny(blaze::process_static)]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

mod search;
#[cfg(test)]
mod tests;
mod write;

use blaze_fetch::index::IndexView;
use blaze_own::{Alloc, String, Vec};
use blaze_text::{Put, PutDisplay as _, Show, Writes as _};

pub use search::{resolve_in, rust_version};
pub use write::{CRATES_IO_SOURCE, lock_in};

/// The most choices one search makes (rule 18). The largest lock known here (1,500 packages)
/// takes a few thousand; a search past this is one the manifests make hopeless.
pub const MOST_CHOICES: u32 = 1 << 20;

/// Text in the caller's allocator.
pub type Text<'a> = String<Alloc<'a>>;

/// Where a local package's dependency is found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum To<'i> {
    /// Another local package, by its index in [`World::locals`].
    Local(u32),
    /// crates.io, at a requirement (`*` when none is written).
    CratesIo { req: &'i str },
}

/// A dependency of a local package.
#[derive(Clone, Copy, Debug)]
pub struct LocalDep<'i> {
    /// The key it is written under, which features name it by.
    pub name: &'i str,
    /// The package's own name.
    pub package: &'i str,
    pub dev: bool,
    pub optional: bool,
    pub default_features: bool,
    pub features: &'i [&'i str],
    pub to: To<'i>,
}

/// A feature of a local package and what it turns on, as written.
#[derive(Clone, Copy, Debug)]
pub struct LocalFeature<'i> {
    pub name: &'i str,
    pub enables: &'i [&'i str],
}

/// A package whose manifest is in the checkout.
#[derive(Clone, Copy, Debug)]
pub struct Local<'i> {
    pub name: &'i str,
    pub version: &'i str,
    pub links: Option<&'i str>,
    /// A workspace member: a root of the graph, with its every feature and its dev dependencies.
    pub member: bool,
    /// `[patch.crates-io]` names it: it stands for crates.io's package of its name wherever its
    /// version is admitted.
    pub patches_crates_io: bool,
    pub deps: &'i [LocalDep<'i>],
    pub features: &'i [LocalFeature<'i>],
}

/// What is resolved.
#[derive(Clone, Copy, Debug)]
pub struct World<'i> {
    pub locals: &'i [Local<'i>],
    /// What a version's own `rust-version` is held against: the members' (`rust-version`), else
    /// the toolchain's. A version that suits more of them is tried first. Empty when it is not
    /// looked at (resolver 1 and 2).
    pub rust: &'i [[u64; 3]],
}

/// The registry's answer for one name, as far as the caller holds it.
#[derive(Clone, Copy)]
pub enum Held<'i> {
    /// Not asked yet: the round ends in [`Step::Need`].
    Unknown,
    /// The registry has no such crate.
    Absent,
    Record(IndexView<'i>),
}

/// The registry's records.
pub trait Records<'i> {
    /// `name` as a dependency names it, in the case it is written in.
    fn held(&self, name: &str) -> Held<'i>;
}

/// What a round came to.
pub enum Step<'i, 'a> {
    /// The names whose records it met and does not hold, sorted, each once.
    Need(Vec<&'i str, Alloc<'a>>),
    Resolved(Resolved<'i, 'a>),
}

/// A package chosen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chosen<'i> {
    pub name: &'i str,
    pub version: &'i str,
    /// The `.crate`'s SHA-256; `None` for a local package.
    pub cksum: Option<[u8; 32]>,
}

/// The graph chosen.
pub struct Resolved<'i, 'a> {
    /// In the lock's order: by name, version, then local packages first.
    pub packages: Vec<Chosen<'i>, Alloc<'a>>,
    /// `(package, what it depends on)`, by index in `packages`, sorted, each once.
    pub edges: Vec<(u32, u32), Alloc<'a>>,
    /// The newest `pubtime` of the versions chosen: a lower bound of when the index was read.
    pub newest: Option<&'i str>,
}

/// Why nothing was chosen: the first dependency that could not be met, with what asked for it.
#[derive(Debug)]
pub enum Refused<'i, 'a> {
    /// A version or requirement in a manifest that is not one.
    Unread { package: &'i str, text: &'i str, why: blaze_semver::Error },
    /// The registry has no crate of this name.
    NoCrate { parent: Text<'a>, package: &'i str },
    /// No version of it is admitted (`yanked` of those the requirement names are yanked).
    NoVersion { parent: Text<'a>, package: &'i str, req: &'i str, yanked: u32 },
    /// A feature a member asks of itself or of a dependency that no candidate has.
    NoFeature { parent: Text<'a>, package: &'i str, feature: &'i str },
    /// Every admitted version conflicts with a package chosen for another.
    Conflict { parent: Text<'a>, package: &'i str, req: &'i str, with: Text<'a> },
    TooManyChoices,
}

impl Show for Refused<'_, '_> {
    fn show<P: Put + ?Sized>(&self, out: &mut P) {
        match self {
            Refused::Unread { package, text, why } => {
                out.str("`").str(package).str("`: `").str(text).str("`: ").put_display(why);
            }
            Refused::NoCrate { parent, package } => {
                out.str("crates.io has no crate `").str(package).str("`, which ").str(parent.as_str()).str(" depends on");
            }
            Refused::NoVersion { parent, package, req, yanked } => {
                out.str("no version of `").str(package).str("` meets `").str(req).str("`, which ").str(parent.as_str()).str(" asks for");
                if *yanked != 0 {
                    out.str(" (").int(*yanked).str(" that would are yanked)");
                }
            }
            Refused::NoFeature { parent, package, feature } => {
                out.str("no version of `").str(package).str("` that ").str(parent.as_str()).str(" admits has the feature `").str(feature).str("`");
            }
            Refused::Conflict { parent, package, req, with } => {
                out.str("`").str(package).str("` at `").str(req).str("`, which ").str(parent.as_str());
                out.str(" asks for, conflicts with ").str(with.as_str());
            }
            Refused::TooManyChoices => {
                out.str("no set of versions found in ").int(MOST_CHOICES).str(" choices");
            }
        }
    }
}
