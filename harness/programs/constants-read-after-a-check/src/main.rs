//! A generic type's constant made of another's, whose array length is a constant too, and the
//! names of `dyn` types that bind an associated type (blaze-semver's `Prerelease::EMPTY` was an
//! unbuilt function in blaze built by blaze, 2026-12-28).
#![feature(allocator_api)]

use std::alloc::{Allocator, Global};
use std::any::type_name;

const INLINE: usize = 22;

enum Repr<A: Allocator> {
    Inline { len: u8, bytes: [u8; INLINE] },
    Heap(Vec<u8, A>),
}

struct Ident<A: Allocator> {
    repr: Repr<A>,
}

impl<A: Allocator> Ident<A> {
    const EMPTY: Ident<A> = Ident { repr: Repr::Inline { len: 0, bytes: [0; INLINE] } };

    fn len(&self) -> usize {
        match &self.repr {
            Repr::Inline { len, bytes } => usize::from(*len) + usize::from(bytes[INLINE - 1]),
            Repr::Heap(v) => v.len(),
        }
    }
}

struct Pre<A: Allocator>(Ident<A>);

impl<A: Allocator> Pre<A> {
    const EMPTY: Pre<A> = Pre(Ident::EMPTY);
}

fn parse<A: Allocator>(alloc: A, text: &str) -> Pre<A> {
    if text.is_empty() {
        return Pre::EMPTY;
    }
    let mut v = Vec::new_in(alloc);
    v.extend_from_slice(text.as_bytes());
    Pre(Ident { repr: Repr::Heap(v) })
}

trait Source {
    type r#Final;
}

fn main() {
    println!("{} {}", parse(Global, "").0.len(), parse(Global, "alpha").0.len());
    println!("{}", type_name::<dyn Iterator<Item = Option<u8>>>());
    println!("{}", type_name::<Box<dyn Fn(u8) -> u16 + Send>>());
    println!("{}", type_name::<dyn Source<r#Final = i8>>());
}
