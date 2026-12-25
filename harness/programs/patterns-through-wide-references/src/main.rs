//! Struct patterns over references to structs whose last field is unsized (`bimap`'s `Wrapper`,
//! whose derived `Hash` and `Debug` match `self` so).

use std::{borrow::Borrow, collections::{HashMap, BTreeMap}, hash::{Hash, Hasher, DefaultHasher}, rc::Rc};
#[derive(Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(transparent)]
pub struct Wrapper<T: ?Sized>(pub T);
impl<T: ?Sized> Wrapper<T> { pub fn wrap(t: &T) -> &Self { unsafe { &*(t as *const T as *const Self) } } }
#[derive(Debug, Eq, Hash, Ord, PartialEq, PartialOrd)] pub struct Ref<T: ?Sized>(pub Rc<T>);
impl<K, Q: ?Sized> Borrow<Wrapper<Q>> for Ref<K> where K: Borrow<Q> { fn borrow(&self) -> &Wrapper<Q> { Wrapper::wrap(self.0.as_ref().borrow()) } }
#[derive(Debug, Hash, PartialEq)] pub struct Two<T: ?Sized> { n: u32, t: T }
fn h<T: Hash + ?Sized>(t: &T) -> u64 { let mut s = DefaultHasher::new(); t.hash(&mut s); s.finish() }
fn main() {
    let mut m = HashMap::new(); m.insert(Ref(Rc::new(String::from("k"))), 1); m.insert(Ref(Rc::new(String::from("j"))), 2);
    println!("{:?} {:?} {:?}", m.get(Wrapper::wrap("k")), m.get(Wrapper::wrap("j")), m.get(Wrapper::wrap("z")));
    let mut b = BTreeMap::new(); b.insert(Ref(Rc::new(String::from("k"))), 1); println!("{:?} {:?}", b.get(Wrapper::wrap("k")), b.get(Wrapper::wrap("q")));
    println!("{} {}", h(Wrapper::wrap("abc")) == h("abc"), h(Wrapper::wrap(&[1u16, 2][..])) == h(&[1u16, 2][..]));
    println!("{:?} {:?}", Wrapper::wrap("abc"), Wrapper::wrap("a") < Wrapper::wrap("b"));
    let t: &Two<[u8]> = &Two { n: 1, t: [1u8, 2, 3] }; println!("{:?} {}", t, h(t) == h(&(1u32, &[1u8, 2, 3][..])));
    let Wrapper(s) = Wrapper::wrap("pat"); println!("{s}"); let Two { n, t } = t; println!("{n} {}", t.len());
    match t { [a, ..] => println!("{a}"), [] => {} }
}
