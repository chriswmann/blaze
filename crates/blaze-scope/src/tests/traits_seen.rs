//! The traits in scope through globs: only what the asking module can see, and nothing a nearer
//! module names itself (polars-core's prelude globs arrow's traits with `pub(crate) use`, and
//! polars-plan globs that prelude: `NumCast::from` was a second candidate for `usize::from`).

use blaze_id::ItemKey;
use blaze_own::Alloc;
use blaze_surface::{Namespace, PathKind};

use super::entry::{Texts, input, resolved};
use crate::names::Written;
use crate::resolve::Names;

const DEP: &str = "#![no_core]
pub mod inner { pub trait Public {} pub trait Crate {} pub trait Private {} pub trait Anon {} pub trait AnonCrate {} pub trait Hidden {} pub trait Deep {} }
pub mod more { pub trait Globbed {} }
pub mod prelude {
    pub use crate::inner::Public;
    pub(crate) use crate::inner::Crate;
    use crate::inner::Private;
    pub use crate::inner::Anon as _;
    pub(crate) use crate::inner::AnonCrate as _;
    pub(crate) use crate::more::*;
    pub use crate::passed::*;
    pub trait Hidden {}
}
pub mod passed { pub use crate::inner::Deep; pub use crate::inner::Hidden; }
pub mod within { use crate::prelude::*; }
pub mod wide { pub mod a { pub(in crate::wide) use crate::inner::Crate; pub use crate::inner::Deep; } pub use self::a::*; }
pub mod reads { use crate::wide::*; }
";
const USER: &str = "#![no_core]
pub mod plain { use dep::prelude::*; }
pub mod own { use dep::prelude::*; pub trait Public {} }
";
static TEXTS: Texts = Texts(&[&[("/dep/lib.rs", DEP)], &[("/user/lib.rs", USER)]]);

#[test]
fn a_glob_brings_the_traits_its_module_and_the_asker_see() {
    let crates = [input("dep", "/dep/lib.rs", &[]), input("user", "/user/lib.rs", &[("dep", 0)])];
    let names: Names<'static> = resolved(&crates, &TEXTS);
    let key = |krate: usize, path: &[&str]| -> ItemKey {
        names.item_at(names.root(krate), Namespace::Types, Written { kind: PathKind::Crate, segments: path }, Alloc::global()).unwrap_or_else(|e| panic!("{path:?}: {e}")).def.key
    };
    let inner = ["Public", "Crate", "Private", "Anon", "AnonCrate", "Hidden", "Deep"];
    // Each trait by its place; `prelude::Hidden` hides the one `passed` passes on.
    let all = |ks: &[ItemKey]| -> std::string::String {
        let mut out: std::vec::Vec<&str> = inner.iter().filter(|n| ks.contains(&key(0, &["inner", n]))).copied().collect();
        if ks.contains(&key(0, &["more", "Globbed"])) {
            out.push("Globbed");
        }
        if ks.contains(&key(0, &["prelude", "Hidden"])) {
            out.push("prelude::Hidden");
        }
        if ks.contains(&key(1, &["own", "Public"])) {
            out.push("own::Public");
        }
        out.join(" ")
    };
    let at = |krate, module: &str| all(&names.traits_in_scope(key(krate, &[module]), Alloc::global()).unwrap_or_else(|e| panic!("{module}: {e}")));
    assert_eq!(at(1, "plain"), "Public Anon Deep prelude::Hidden", "another crate sees what is `pub`");
    assert_eq!(at(1, "own"), "Anon Deep prelude::Hidden own::Public", "a module's own name hides a glob's");
    assert_eq!(at(0, "within"), "Public Crate Anon AnonCrate Deep Globbed prelude::Hidden", "the crate sees `pub(crate)` too, and no private import");
    assert_eq!(at(0, "wide"), "Crate Deep", "the importer sees `pub(in crate::wide)`");
    assert_eq!(at(0, "reads"), "Deep", "and what it passes on is no wider");
    let exported = names.traits_exported(key(0, &["prelude"]), key(1, &["plain"]), Alloc::global()).unwrap_or_else(|e| panic!("exported: {e}"));
    assert_eq!(all(&exported), "Public Anon Deep prelude::Hidden", "a block's glob sees the same");
}
