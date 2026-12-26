//! An item a macro writes in a body, whose own body calls a macro by a `$crate` path that writes
//! a block of items: that block is a module of its own, for a static's initialiser and a fn's
//! body, each time the outer macro is used. The shape is bitvec's `bits!`, whose
//! `static DATA: .. = $crate::bitarr!(const ..);` bson uses twice in one method.

use dep::{Arr, bits};

struct Prefix(u16, usize);

impl Prefix {
    fn new(wide: bool) -> Self {
        let r: (&Arr, usize);
        if wide {
            r = bits![static 1];
        } else {
            r = bits![static 5];
        }
        Prefix(r.0.v[0] + r.0.v[1] + r.0.rest, r.1)
    }
}

fn main() {
    let (wide, narrow) = (Prefix::new(true), Prefix::new(false));
    println!("{} {} {} {}", wide.0, wide.1, narrow.0, narrow.1);
    println!("{} {}", dep::sum!(20), dep::sum!(30));
}
