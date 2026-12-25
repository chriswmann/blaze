//! The macro side's `links` overrides (D237): what a package with `links = "<lib>"` is told
//! when it is compiled into a proc macro's module, in place of running its build script.
//!
//! cargo has the same mechanism (`[target.<triple>.<links>]` in its configuration: "the build
//! script will not be run, and the metadata specified will be used instead"). blaze states it for
//! one target, `wasm64-blaze-wasip1`, and for one reason: a macro module is sandboxed and links
//! no C library, so a script that LOOKS for one on the machine (openssl-sys asks pkg-config,
//! then compiles a header) has nothing to find. sqlx-macros with `tls-native-tls` is such a
//! macro: it links the whole client and never opens a TLS connection while it expands a derive.
//!
//! - An override describes ONE version of the library, stated here and the same on every
//!   machine, so a macro's module stays a function of its sources (rule 21).
//! - The library itself is absent. A function its package declares is imported from
//!   [`crate::guest_stops::ABSENT_C_MODULE`], and calling it stops the macro naming the function (blaze-proc-macro
//!   `guest_stops.rs`): never a stub that returns something.
//! - The host side is untouched: there the script runs, over the machine's own library.

use blaze_ids::{ContentId, Hasher};

/// The table's form: a change of what an override MEANS (not of its text, which is hashed)
/// moves it.
const DOMAIN: &str = "blaze macro-side links overrides 1";

/// What the package with this `links` is told.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LinksOverride {
    /// The package's `links` value, as cargo's configuration names an override.
    pub links: &'static str,
    /// The script's standard output, as the script would have printed it.
    pub prints: &'static [u8],
}

/// Every override, sorted by `links`.
///
/// `openssl`: OpenSSL 3.0.0 as upstream configures it (SSLv3 methods off), in the words of
/// openssl-sys 0.9.119's `build/main.rs` and `build/cfgs.rs`. No `include`: there is no folder.
/// Readers: `openssl` and `native-tls` read `DEP_OPENSSL_VERSION_NUMBER` and `DEP_OPENSSL_CONF`.
pub const MACRO_SIDE: &[LinksOverride] = &[LinksOverride {
    links: "openssl",
    prints: b"cargo:rustc-cfg=openssl
cargo:rustc-cfg=ossl101
cargo:rustc-cfg=ossl102
cargo:rustc-cfg=ossl102f
cargo:rustc-cfg=ossl102h
cargo:rustc-cfg=ossl110
cargo:rustc-cfg=ossl110f
cargo:rustc-cfg=ossl110g
cargo:rustc-cfg=ossl110h
cargo:rustc-cfg=ossl111
cargo:rustc-cfg=ossl111b
cargo:rustc-cfg=ossl111c
cargo:rustc-cfg=ossl111d
cargo:rustc-cfg=ossl300
cargo:rustc-cfg=osslconf=\"OPENSSL_NO_SSL3_METHOD\"
cargo:conf=OPENSSL_NO_SSL3_METHOD
cargo:version_number=30000000
",
}];

/// The override of the package whose `links` is `links`, if it has one.
pub fn macro_side(links: Option<&str>) -> Option<&'static LinksOverride> {
    let links = links?;
    MACRO_SIDE.iter().find(|o| o.links == links)
}

/// The digest of every override: an input of each macro module whose dependencies have build
/// scripts (blaze-cli wasm64_compile.rs `DepProbeIdentity`).
pub fn id() -> ContentId {
    let mut h = Hasher::new(DOMAIN);
    for o in MACRO_SIDE {
        h.part(o.links.as_bytes());
        h.part(o.prints);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::{MACRO_SIDE, macro_side};
    use crate::instr::{Line, OutputLimits, lines};

    /// Each override's text is read by the one parser of a script's output, every line an
    /// instruction (a typing slip would be dropped as a plain line and never seen).
    #[test]
    fn every_line_of_an_override_is_an_instruction() {
        for o in MACRO_SIDE {
            let mut read = 0;
            let prints = o.prints.strip_suffix(b"\n").expect("ends its last line, as `println!` does");
            for (at, line) in lines(prints, OutputLimits::DEFAULT).expect("within the limits") {
                assert!(matches!(line, Line::Instr(..)), "{} line {at}: {line:?}", o.links);
                read += 1;
            }
            assert!(read > 0, "{} says nothing", o.links);
        }
        assert!(MACRO_SIDE.is_sorted_by(|a, b| a.links < b.links), "sorted, each `links` once");
    }

    #[test]
    fn a_package_without_an_override_has_none() {
        assert_eq!(macro_side(Some("openssl")).map(|o| o.links), Some("openssl"));
        assert_eq!(macro_side(Some("z")), None);
        assert_eq!(macro_side(None), None);
    }
}
