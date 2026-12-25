//! The import modules a wasm64 guest names a function from that no host defines: each import is
//! given to the one module that asks it as a call that stops the guest naming the function
//! (blaze-proc-macro `guest_stops.rs`), so a macro that never reaches it runs. blaze-ladder's
//! link (`run/wasm64.rs`) writes them.

/// A C function whose library the sandbox has not (D237, [`crate::links_override`]): the
/// import's name is the function's.
pub const ABSENT_C_MODULE: &str = "blaze_absent_c";

/// A Rust function blaze could not compile for the guest (D239): the import's name is the
/// function's and why.
pub const UNBUILT_FN_MODULE: &str = "blaze_unbuilt_fn";

/// A host function called with other types than it has ([`crate::wasi64`]): the import's name is
/// the function's and the call's types.
pub const MISTYPED_C_MODULE: &str = "blaze_mistyped_c";
