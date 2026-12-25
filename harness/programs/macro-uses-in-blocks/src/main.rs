use dep::proc::Set;
mod inner { pub fn inner() -> u8 { 3 } pub struct Other(pub u8); pub trait Tr { fn tr(&self) -> u8 { 5 } } impl Tr for u8 {} impl Other { pub fn new() -> Other { Other(4) } } }
fn beside() -> u8 { use inner::{inner, Other, Tr}; let o: Other = Other::new(); inner() + o.0 + 1u8.tr() }
fn main() { println!("{} {} {}", dep::Mf::A.overloads().n(), dep::Mf::B.overloads().n(), beside()); }
