// `Arc::from(boxed)` where an `Arc<dyn Tr>` is expected: the parameter is the object itself.
use std::{sync::Arc, collections::HashMap};
trait O { fn n(&self) -> u32; }
struct Z(u32); impl O for Z { fn n(&self) -> u32 { self.0 } }
#[derive(Default)] struct E { store: Option<Arc<dyn O>>, kids: HashMap<String, E> }
fn a(e: &mut E, b: Box<dyn O>) { e.store.insert(Arc::from(b)); }
fn c(e: &mut E, b: Box<dyn O>) -> Arc<dyn O> { let s = Arc::clone(e.store.insert(Arc::from(b))); s }
fn d(e: &mut E, b: Box<dyn O>) -> Arc<dyn O> { let s = Arc::clone(match &e.store { None => e.store.insert(Arc::from(b)), Some(x) => x }); s }
fn f(b: Box<dyn O>) -> Arc<dyn O> { Arc::from(b) }
fn g(m: &mut HashMap<String, E>, b: Box<dyn O>) -> Arc<dyn O> { let mut e = m.entry("a".into()).or_default(); for s in ["b", "c"] { e = e.kids.entry(s.to_string()).or_default(); } let s = Arc::clone(match &e.store { None => e.store.insert(Arc::from(b)), Some(x) => x }); s }
fn main() { let mut e = E::default(); a(&mut e, Box::new(Z(1))); println!("{} {} {}", c(&mut e, Box::new(Z(2))).n(), d(&mut e, Box::new(Z(3))).n(), f(Box::new(Z(4))).n()); println!("{}", g(&mut HashMap::new(), Box::new(Z(5))).n()); }
