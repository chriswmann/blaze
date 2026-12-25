use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
thread_local!(static LOG: RefCell<String> = const { RefCell::new(String::new()) });
fn log(s: &str) { LOG.with(|l| l.borrow_mut().push_str(s)); }
fn take(what: &str) { println!("{what}: {}", LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))); }
struct N(&'static str);
impl Drop for N { fn drop(&mut self) { log(self.0); log(" "); } }
trait Tr { fn hi(&self) -> u32; }
impl Tr for N { fn hi(&self) -> u32 { 7 } }
#[repr(align(64))]
struct Big(N);
impl Tr for Big { fn hi(&self) -> u32 { 8 } }
struct Tail<T: ?Sized> { a: N, k: u8, t: T }
struct Own<T: ?Sized> { a: N, t: T }
impl<T: ?Sized> Drop for Own<T> { fn drop(&mut self) { log("own("); log(self.a.0); log(") "); } }
struct Nest<T: ?Sized> { b: N, inner: Own<T> }
#[repr(C, packed)]
struct Pk<T> { x: u8, v: T, w: T }
struct Boom;
impl Drop for Boom { fn drop(&mut self) { log("boom "); if !std::thread::panicking() { panic!("x") } } }
impl Tr for Boom { fn hi(&self) -> u32 { 9 } }
struct Al(u64, N);
impl Drop for Al { fn drop(&mut self) { assert_eq!((self as *const Al as usize) % 8, 0); log(if self.0 == 5 { "al " } else { "BAD " }); } }
fn main() { only();
    let b: Box<Tail<dyn Tr>> = Box::new(Tail { a: N("a"), k: 1, t: N("t") });
    print!("{} ", b.t.hi() + b.k as u32); drop(b); take("dyn tail");
    let b: Box<Tail<dyn Tr>> = Box::new(Tail { a: N("a"), k: 1, t: Big(N("big")) });
    print!("{} ", b.t.hi()); drop(b); take("aligned dyn tail");
    let b: Box<Tail<[N]>> = Box::new(Tail { a: N("a"), k: 1, t: [N("0"), N("1"), N("2")] });
    drop(b); take("slice tail");
    let b: Box<Own<dyn Tr>> = Box::new(Own { a: N("a"), t: N("t") });
    drop(b); take("own dyn");
    let b: Box<Nest<[N]>> = Box::new(Nest { b: N("b"), inner: Own { a: N("a"), t: [N("0"), N("1")] } });
    drop(b); take("nested slice");
    let b: Box<Nest<dyn Tr>> = Box::new(Nest { b: N("b"), inner: Own { a: N("a"), t: Big(N("big")) } });
    drop(b); take("nested dyn");
    let m: Arc<Mutex<dyn Tr>> = Arc::new(Mutex::new(N("m"))); print!("{} ", m.lock().unwrap().hi()); drop(m); take("arc mutex");
    let m: Box<Mutex<dyn Tr>> = Box::new(Mutex::new(N("bm"))); drop(m); take("box mutex");
    let m: Rc<RefCell<[N]>> = Rc::new(RefCell::new([N("x"), N("y")])); drop(m); take("rc refcell");
    let m: Box<RefCell<[N]>> = Box::new(RefCell::new([N("x"), N("y")])); drop(m); take("box refcell");
    let b: Box<Tail<dyn Tr>> = Box::new(Tail { a: N("a"), k: 1, t: Boom });
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(b))); print!("{} ", r.is_err()); take("boom tail");
    let b: Box<Nest<[N]>> = Box::new(Nest { b: N("b"), inner: Own { a: N("a"), t: [] } }); drop(b); take("empty");
    let p = Pk { x: 3, v: Al(5, N("p1")), w: Al(5, N("p2")) }; print!("{} ", { p.x }); drop(p); take("packed");
    let p = Pk { x: 3, v: Al(5, N("p1")), w: Al(5, N("p2")) }; let Pk { v, .. } = p; log("| "); drop(v); take("packed part");
    let a = Al(5, N("raw")); let r = unsafe { std::ptr::read_unaligned(&a) }; std::mem::forget(a); drop(r); take("read_unaligned");
    let c = Cell::new(1u8); c.set(2);
}
struct OnlyTail<T: ?Sized> { k: u8, t: T }
#[used] static F: fn() = only;
fn only() {
    let b: Box<OnlyTail<dyn Tr>> = Box::new(OnlyTail { k: 1, t: N("only") }); let _ = b.k; drop(b); take("only tail");
    let b: Box<OnlyTail<[N]>> = Box::new(OnlyTail { k: 1, t: [N("o1"), N("o2")] }); let _ = b.k; drop(b); take("only slice");
}
