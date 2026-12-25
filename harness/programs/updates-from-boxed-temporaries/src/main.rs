//! `..*temporary` moves the named fields out of a box no variable holds; the rest of the box
//! is dropped with the temporary, through a panic too.

#[derive(Clone, Debug)] pub struct Field { pub name: String, pub dtype: Dt, pub nullable: bool, pub md: Option<std::sync::Arc<u32>> }
#[derive(Clone, Debug)] pub enum Dt { Int, Time, List(Box<Field>), Fixed(Box<Field>, usize) }
impl Dt { pub fn phys(&self) -> Dt { use Dt::*; match self {
    Time => Int,
    List(field) => List(Box::new(Field { dtype: field.dtype.phys(), ..*field.clone() })),
    Fixed(field, w) => Fixed(Box::new(Field { dtype: field.dtype.phys(), ..*field.clone() }), *w),
    _ => self.clone() } } }
use std::cell::RefCell;
thread_local!(static LOG: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) });
pub struct D(&'static str);
impl Drop for D { fn drop(&mut self) { LOG.with_borrow_mut(|l| l.push(self.0)); } }
fn d(s: &'static str) -> D { D(s) }
pub struct S { a: D, b: D, c: D, n: u32 }
pub struct O { s: S, t: D, b: Box<S> }
fn s() -> S { S { a: d("a"), b: d("b"), c: d("c"), n: 1 } }
fn take() -> Vec<&'static str> { LOG.with_borrow_mut(std::mem::take) }
fn boom(on: bool) -> D { if on { panic!("boom") } d("new") }
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    let f = |d| Field { name: "f".into(), dtype: d, nullable: true, md: Some(4.into()) };
    println!("{:?}", Dt::Fixed(Box::new(f(Dt::List(Box::new(f(Dt::Time))))), 3).phys());
    let x = S { a: d("new"), ..*Box::new(s()) }; print!("{:?} ", take()); drop(x); println!("{:?}", take());
    let x = S { n: 2, ..*Box::new(s()) }; print!("{:?} ", take()); println!("{}", x.n); drop(x); println!("{:?}", take());
    let x = S { b: d("new"), ..O { s: s(), t: d("t"), b: Box::new(s()) }.s }; print!("{:?} ", take()); drop(x); println!("{:?}", take());
    let x = S { c: d("new"), ..*O { s: S { a: d("1"), b: d("2"), c: d("3"), n: 1 }, t: d("t"), b: Box::new(s()) }.b }; print!("{:?} ", take()); drop(x); println!("{:?}", take());
    let x = S { a: d("na"), b: d("nb"), c: d("nc"), ..*Box::new(s()) }; print!("{:?} ", take()); drop(x); println!("{:?}", take());
    let b = Box::new(s()); let x = S { a: d("new"), ..*b }; print!("{:?} ", take()); drop(x); println!("{:?}", take());
    for on in [false, true] {
        let r = std::panic::catch_unwind(|| { let x = S { a: boom(on), ..*Box::new(s()) }; x.n });
        println!("{:?} {:?}", r.ok(), take());
    }
    for on in [false, true] {
        let r = std::panic::catch_unwind(|| (S { a: d("new"), ..*Box::new(s()) }, boom(on)).0.n);
        println!("{:?} {:?}", r.ok(), take());
    }
}
