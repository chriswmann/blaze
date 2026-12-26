// A loop whose first future is large and whose match on a copied value awaits again: the two
// share the coroutine state's bytes, so the copy must end wherever its arm is chosen (a plain
// guard, an or-pattern's, an `if let` one, a guard that fails first, a binding by reference).
use std::{cell::Cell, future::Future, pin::{pin, Pin}, task::{Context, Poll, Waker}};
struct Pause(bool);
impl Future for Pause {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0 { Poll::Ready(()) } else { self.0 = true; Poll::Pending }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Code(u16);
const NINE: Code = Code(9);
const EIGHT: Code = Code(8);
struct Failure { code: Option<Code>, text: String }
impl Failure {
    fn status(&self) -> Option<Code> { self.code }
    fn both(&self) -> (Option<Code>, u64) { (self.code, 40) }
}
async fn send(n: &Cell<u16>) -> Result<String, Failure> {
    let big = std::hint::black_box([n.get(); 900]);
    Pause(false).await;
    n.set(big[7] - 1);
    match big[899] { 5 => Ok("sent".into()), k => Err(Failure { code: Some(Code(k)), text: format!("status {k}") }) }
}
async fn make(n: u16) -> Result<u16, String> {
    let some = std::hint::black_box([n; 40]);
    Pause(false).await;
    if n == 0 { Err("make".into()) } else { Ok(some[39]) }
}
async fn plain(n: &Cell<u16>, ok: u16) -> Result<String, String> {
    loop {
        match send(n).await {
            Ok(r) => return Ok(r),
            Err(f) => match f.status() { Some(NINE) if n.get() == 8 => { make(ok).await?; } _ => return Err(f.text) },
        }
    }
}
async fn alternatives(n: &Cell<u16>, ok: u16) -> Result<String, String> {
    let mut left = 3;
    loop {
        let r = send(n).await;
        match r {
            Ok(r) => return Ok(r),
            Err(f) => match f.status() { Some(NINE | EIGHT) if left > 1 => { left -= 1; make(ok).await?; } _ => return Err(f.text) },
        }
    }
}
async fn bound_alternatives(n: &Cell<u16>, ok: u16) -> Result<String, String> {
    let mut seen = 0;
    loop {
        let r = send(n).await;
        match r {
            Ok(r) => return Ok(r + &seen.to_string()),
            Err(f) => match f.both() {
                (Some(Code(k @ 9)), b) | (Some(Code(k @ 7)), b) if b == 40 => { seen += make(ok).await? + k; }
                (Some(Code(k)), b) => { seen += make(k).await? + b as u16; }
                _ => return Err(f.text),
            },
        }
    }
}
async fn if_let_guard(n: &Cell<u16>, ok: u16) -> Result<String, String> {
    let mut seen = 0;
    loop {
        let r = send(n).await;
        match r {
            Ok(r) => return Ok(r + &seen.to_string()),
            Err(f) => match f.status() {
                Some(NINE | EIGHT) if let Some(k) = n.get().checked_sub(8) => { seen += 100 + make(ok).await? + k; }
                Some(c) if let 7 | 8 = c.0 => { seen += make(c.0).await?; }
                _ => return Err(f.text),
            },
        }
    }
}
async fn by_reference(n: &Cell<u16>, ok: u16) -> Result<String, String> {
    let mut seen = 0;
    loop {
        let r = send(n).await;
        match r {
            Ok(r) => return Ok(r + &seen.to_string()),
            Err(f) => match f.status() {
                Some(ref c) if c.0 > 6 => { seen += make(ok).await? + c.0; }
                Some(ref c) => { seen += make(1).await? * c.0; }
                None => return Err(f.text),
            },
        }
    }
}
fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut c = Context::from_waker(Waker::noop());
    loop { if let Poll::Ready(v) = f.as_mut().poll(&mut c) { return v; } }
}
fn main() {
    for ok in [1, 0] {
        let n = || Cell::new(9);
        println!("{:?}", run(plain(&n(), ok)));
        println!("{:?}", run(alternatives(&n(), ok)));
        println!("{:?}", run(bound_alternatives(&n(), ok)));
        println!("{:?}", run(if_let_guard(&n(), ok)));
        println!("{:?}", run(by_reference(&n(), ok)));
    }
}
