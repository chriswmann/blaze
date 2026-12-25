//! `size_of::<Self>()` in an associated type of an impl for a type that is no plain path.

use std::mem::size_of;
pub trait Sz { type B; fn b(&self) -> usize { size_of::<Self::B>() } }
macro_rules! sz { ($($t:ty),*) => { $( impl Sz for $t { type B = [u8; size_of::<Self>()]; } )* } }
pub struct G<T>(pub T);
sz!([u32; 3], (u8, u32), [u32; 2], &'static u8, G<u16>, G<[u64; 2]>, *const u8, [(u8, u8); 5], Option<bool>, f64);
fn main() { println!("{} {} {} {} {} {} {} {} {} {}", [0u32; 3].b(), (1u8, 1u32).b(), [0u32; 2].b(), (&3u8).b(), G(1u16).b(), G([1u64; 2]).b(), (&3u8 as *const u8).b(), [(1u8, 2u8); 5].b(), Some(true).b(), 1f64.b()); }
