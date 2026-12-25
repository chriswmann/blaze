use std::{cell::RefCell, pin::Pin, rc::Rc, sync::Arc};
trait T {
    fn rc(self: Rc<Self>) -> usize;
    fn arc(self: Arc<Self>, k: usize) -> usize;
    fn pin(self: Pin<Rc<Self>>) -> usize;
    fn pin_box(self: Pin<Box<Self>>) -> usize;
}
struct A(usize, String);
impl T for A {
    fn rc(self: Rc<Self>) -> usize { self.0 + self.1.len() + Rc::strong_count(&self) }
    fn arc(self: Arc<Self>, k: usize) -> usize { self.0 * k }
    fn pin(self: Pin<Rc<Self>>) -> usize { self.0 + 7 }
    fn pin_box(self: Pin<Box<Self>>) -> usize { self.0 + 9 }
}
impl<X: T> T for RefCell<X> {
    fn rc(self: Rc<Self>) -> usize { std::mem::size_of_val(&*self) + 1 }
    fn arc(self: Arc<Self>, k: usize) -> usize { k }
    fn pin(self: Pin<Rc<Self>>) -> usize { 2 }
    fn pin_box(self: Pin<Box<Self>>) -> usize { 3 }
}
impl Drop for A { fn drop(&mut self) { println!("drop {}", self.1) } }
trait Disp<'a, S> { fn into_any(self: Rc<Self>) -> Rc<dyn std::any::Any + 'a> where Self: 'static; fn n(&self, s: S) -> S; }
impl<'a, S> Disp<'a, S> for RefCell<A> { fn into_any(self: Rc<Self>) -> Rc<dyn std::any::Any + 'a> where Self: 'static { self } fn n(&self, s: S) -> S { s } }
fn main() {
    let r: Rc<dyn T> = Rc::new(A(1, "rc".into()));
    println!("{}", r.clone().rc());
    let a: Arc<dyn T> = Arc::new(A(5, "arc".into()));
    println!("{}", a.arc(3));
    let p: Pin<Rc<dyn T>> = Rc::pin(A(3, "pin".into()));
    println!("{}", p.pin());
    let b: Pin<Box<dyn T>> = Box::pin(A(4, "box".into()));
    println!("{}", b.pin_box());
    let c: Rc<dyn T> = Rc::new(RefCell::new(A(6, "cell".into())));
    println!("{}", c.rc());
    let d: Rc<dyn Disp<'static, u8>> = Rc::new(RefCell::new(A(8, "disp".into())));
    println!("{} {}", d.n(4), d.into_any().downcast::<RefCell<A>>().map(|a| a.borrow().0).unwrap_or(0));
}
