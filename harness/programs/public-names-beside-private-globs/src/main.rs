//! A name two globs of a dependency's module give, one public and one private: to another crate
//! only the public one is there, so it is not ambiguous. The shape is polars-plan's
//! `dsl::functions::max_horizontal`.

use dep::functions::widest as named;

fn main() {
    println!("{} {} {}", dep::functions::widest(2, 3), named(7, 4), dep::functions::uses_the_private_glob());
}
