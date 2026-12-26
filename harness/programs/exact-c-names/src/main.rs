//! A C name written with LLVM's mark (`"\u{1}f"`, bindgen's spelling): on Linux it is `f`, for a
//! declaration and for a definition.

use std::ffi::{CStr, c_char};

unsafe extern "C" {
    #[link_name = "\u{1}strlen"]
    fn marked_length(text: *const c_char) -> usize;
    #[link_name = "\u{1}doubled"]
    fn marked_double(n: u32) -> u32;
    #[link_name = "tripled"]
    fn plain_triple(n: u32) -> u32;
}

#[unsafe(no_mangle)]
extern "C" fn doubled(n: u32) -> u32 {
    n * 2
}

#[unsafe(export_name = "\u{1}tripled")]
extern "C" fn triple(n: u32) -> u32 {
    n * 3
}

fn main() {
    let text: &CStr = c"exact";
    println!("{}", unsafe { marked_length(text.as_ptr()) });
    println!("{} {}", unsafe { marked_double(4) }, unsafe { plain_triple(4) });
}
