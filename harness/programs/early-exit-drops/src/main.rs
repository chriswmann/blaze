use std::cell::RefCell;
use std::hint::black_box as bb;
use std::panic::{catch_unwind, AssertUnwindSafe};
thread_local!(static LOG: RefCell<String> = RefCell::new(String::new()));
fn log(s: &str) { LOG.with(|l| { let mut l = l.borrow_mut(); if !l.is_empty() { l.push(' '); } l.push_str(s); }) }
struct D(u32);
impl Drop for D { fn drop(&mut self) { log(&self.0.to_string()); } }
impl D { fn r(&self) -> &D { self } fn m(self, _a: D, _b: D) -> u32 { 0 } fn by(&self, _a: D) -> u32 { 0 } }
struct T { a: D, b: D }
struct N { t: T, z: D }
fn mk(n: u32, bad: u32) -> Option<D> { if n == bad { None } else { Some(D(n)) } }
fn two(_a: D, _b: D) -> u32 { log("two"); 0 }
fn three(_a: D, _b: &D, _c: D) -> u32 { log("three"); 0 }
fn pn(on: bool) -> D { if on { panic!("x") } D(77) }

fn lit(b: u32) -> Option<T> { Some(T { a: mk(1, b)?, b: mk(2, b)? }) }
fn tup(b: u32) -> Option<(D, D, D)> { Some((mk(1, b)?, mk(2, b)?, mk(3, b)?)) }
fn arr(b: u32) -> Option<[D; 3]> { Some([mk(1, b)?, mk(2, b)?, mk(3, b)?]) }
fn nest(b: u32) -> Option<N> { Some(N { t: T { a: mk(1, b)?, b: mk(2, b)? }, z: mk(3, b)? }) }
fn args(b: u32) -> Option<u32> { Some(two(mk(1, b)?, mk(2, b)?)) }
fn recv(b: u32) -> Option<u32> { Some(mk(1, b)?.m(mk(2, b)?, mk(3, b)?)) }
fn temps(b: u32) -> Option<u32> { Some(three(D(1), mk(2, b)?.r(), mk(3, b)?)) }
fn boxed(b: u32) -> Option<Box<T>> { Some(Box::new(T { a: mk(1, b)?, b: mk(2, b)? })) }
fn inner(b: u32) -> Option<u32> { let _o = D(9); Some(two(D(1), { let _l = D(5); mk(2, b)? })) }
fn inner_panic(b: u32) -> Option<u32> { let _o = D(9); Some(two(D(1), { let _l = D(5); pn(b == 2) })) }
fn brk(b: u32) -> Option<u32> { let _o = D(9); let mut i = 0; let r = loop { i += 1; let _k = D(10 + i); two(D(20 + i), if i == b { break D(30) } else { D(40 + i) }); if i > 2 { break D(31) } }; log("after"); drop(r); None }
fn cont(b: u32) -> Option<u32> { for i in 1..4 { two(D(i), if i == b { continue } else { D(10 + i) }); } None }
fn label(b: u32) -> Option<u32> { let x = two(D(1), 'a: { two(D(2), if b == 1 { break 'a D(3) } else { D(4) }); D(5) }); Some(x) }
fn outer_loop(b: u32) -> Option<u32> { 'o: for i in 1..3 { let _t = T { a: D(i), b: loop { two(D(10 + i), if i == b { continue 'o } else { D(20 + i) }); break D(30 + i) } }; } None }
fn moved(b: u32) -> Option<u32> { let x = D(1); let y = D(2); Some(two(x, if b == 1 { return None } else { y })) }
fn ret_dep(b: u32) -> Option<D> { let x = D(1); Some(T { a: D(2), b: if b == 1 { return Some(x) } else { D(3) } }.b_()) }
impl T { fn b_(self) -> D { self.b } }
fn by_ref(b: u32) -> Option<u32> { Some(D(1).by(mk(2, b)?)) }
fn upd(b: u32) -> Option<T> { Some(T { a: mk(1, b)?, ..T { a: D(3), b: mk(2, b)? } }) }
fn assign(b: u32) -> Option<u32> { let mut x = D(1); log("x"); x = T { a: D(2), b: mk(3, b)? }.b_(); drop(x); None }
fn vecm(b: u32) -> Option<Vec<D>> { Some(vec![mk(1, b)?, mk(2, b)?, mk(3, b)?]) }
fn clos(b: u32) -> Option<u32> { let f = |p: D, q: D| { two(p, q) }; Some(f(mk(1, b)?, mk(2, b)?)) }
fn dynf(b: u32) -> Option<u32> { let f: Box<dyn FnOnce(D, D) -> u32> = Box::new(two); Some(f(mk(1, b)?, mk(2, b)?)) }
fn cond(b: u32) -> Option<u32> { Some(two(D(1), if let Some(d) = mk(2, b) { d } else { return None })) }
fn mtch(b: u32) -> Option<u32> { Some(two(D(1), match (mk(2, b), D(8)) { (Some(d), _) => d, (None, e) => { let _q = D(7); drop(e); return None } })) }

fn poll<F: std::future::Future>(f: &mut std::pin::Pin<Box<F>>) -> bool { let w = std::task::Waker::noop(); f.as_mut().poll(&mut std::task::Context::from_waker(w)).is_ready() }
struct Y(bool); impl std::future::Future for Y { type Output = D; fn poll(mut self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<D> { if self.0 { std::task::Poll::Ready(D(6)) } else { self.0 = true; std::task::Poll::Pending } } }
async fn asy(b: u32) -> Option<u32> { let _o = D(9); Some(two(D(1), if b == 3 { mk(3, 3)? } else { Y(false).await })) }

macro_rules! t { ($f:ident $($b:literal => $want:literal),* $(,)?) => { $({
    LOG.with(|l| l.borrow_mut().clear());
    let r = catch_unwind(|| $f(bb($b)));
    let got = LOG.with(|l| l.borrow().clone());
    let bad = got != $want; if bad { FAILS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
    println!("{} {}({}) got [{}] want [{}]", if bad { "BAD" } else { "ok " }, stringify!($f), $b, got, $want); drop(r);
})* } }
static FAILS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    t!(lit 1 => "", 2 => "1", 9 => "");
    t!(tup 1 => "", 2 => "1", 3 => "2 1", 9 => "");
    t!(arr 2 => "1", 3 => "2 1", 9 => "");
    t!(nest 1 => "", 2 => "1", 3 => "1 2", 9 => "");
    t!(args 1 => "", 2 => "1", 9 => "two 2 1");
    t!(recv 1 => "", 2 => "1", 3 => "2 1", 9 => "3 2 1");
    t!(temps 2 => "1", 3 => "1 2", 9 => "three 3 1 2");
    t!(boxed 1 => "", 2 => "1", 9 => "");
    t!(inner 2 => "5 1 9", 9 => "5 two 2 1 9");
    t!(inner_panic 2 => "5 1 9", 9 => "5 two 77 1 9");
    t!(brk 1 => "21 11 after 30 9", 2 => "two 41 21 11 22 12 after 30 9");
    t!(cont 1 => "1 two 12 2 two 13 3", 3 => "two 11 1 two 12 2 3");
    t!(label 1 => "2 two 3 1", 2 => "two 4 2 two 5 1");
    t!(outer_loop 1 => "11 1 two 22 12 2 32", 9 => "two 21 11 1 31 two 22 12 2 32");
    t!(moved 1 => "1 2", 2 => "two 2 1");
    t!(ret_dep 1 => "2", 2 => "2 1");
    t!(by_ref 2 => "1", 9 => "2 1");
    t!(upd 1 => "", 2 => "3 1", 9 => "3");
    t!(assign 3 => "x 2 1", 9 => "x 2 1 3");
    t!(vecm 2 => "1", 3 => "2 1", 9 => "");
    t!(clos 1 => "", 2 => "1", 9 => "two 2 1");
    t!(dynf 1 => "", 2 => "1", 9 => "two 2 1");
    t!(cond 2 => "1", 9 => "two 2 1");
    t!(mtch 2 => "8 7 1", 9 => "two 2 1 8");
    for (b, polls, want) in [(3, 1, "1 9"), (0, 1, "1 9"), (0, 2, "two 6 1 9")] {
        LOG.with(|l| l.borrow_mut().clear());
        let mut f = Box::pin(asy(b)); for _ in 0..polls { let _ = catch_unwind(AssertUnwindSafe(|| poll(&mut f))); } drop(f);
        let got = LOG.with(|l| l.borrow().clone());
        if got != want { FAILS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
        println!("{} async({b},{polls}) got [{got}] want [{want}]", if got == want { "ok " } else { "BAD" });
    }
    println!("fails {}", FAILS.load(std::sync::atomic::Ordering::Relaxed));
}
