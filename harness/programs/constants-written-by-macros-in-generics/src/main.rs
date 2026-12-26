// An anonymous constant that names a type parameter only inside a macro call.
use std::mem::size_of;
macro_rules! words { ($t:ty) => { size_of::<$t>() / 4 }; }
macro_rules! fixed { ($t:ident) => { { const fn n(_: usize) -> usize { 3 } n(stringify!($t).len()) } }; }
struct V<T>([T; 4]);
impl V<u32> { fn split(self) -> [u32; words!([u32; 4])] { self.0 } }
fn same<T: Copy + Default>() -> [T; fixed!(T)] { [T::default(); fixed!(T)] }
fn main() { println!("{:?} {:?}", V([1u32, 2, 3, 4]).split(), same::<u8>()); }
