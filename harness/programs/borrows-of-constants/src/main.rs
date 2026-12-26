// Borrows of constant expressions: promoted to `'static` where the value has no destructor,
// else a temporary that an `.await` in its statement holds and that drops at its end.
use std::{future::Future, pin::{pin, Pin}, task::{Context, Poll, Waker}};
struct Y(bool);
impl Future for Y { type Output = (); fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> { if self.0 { Poll::Ready(()) } else { self.0 = true; Poll::Pending } } }
struct B(u32); impl Drop for B { fn drop(&mut self) { println!("drop B {}", self.0) } }
enum N { Std(u32), Own(B) }
const PLAIN: N = N::Std(7);
const VIA: N = PLAIN;
const OWNED: N = N::Own(B(9));
struct H; impl H { const X: N = N::Std(11); }
fn read(n: &N) -> u32 { match n { N::Std(a) => *a, N::Own(b) => b.0 } }
async fn go(x: u32) -> Result<u32, u32> { Y(false).await; println!("after"); if x > 8 { Err(x) } else { Ok(x) } }
async fn a() -> u32 { match go(read(&PLAIN)).await { Ok(x) => x, Err(x) => 100 + x } }
async fn b() -> u32 { match go(read(&OWNED)).await { Ok(x) => x, Err(x) => { println!("arm"); 100 + x } } }
async fn c() -> u32 { let r = go(read(&OWNED)).await; println!("let done"); r.unwrap_or(1) }
fn p() -> [&'static N; 4] { [&PLAIN, &VIA, &H::X, &N::Std(3)] }
fn smash() -> u64 { let a = std::hint::black_box([0xAAu64; 64]); a.iter().fold(0, |x, y| x ^ y) }
fn run<F: Future>(f: F) -> F::Output { let mut f = pin!(f); let mut c = Context::from_waker(Waker::noop()); loop { if let Poll::Ready(v) = f.as_mut().poll(&mut c) { return v; } } }
fn coroutines() { println!("{}", run(a())); println!("{}", run(b())); println!("{}", run(c())); let v = p(); smash(); println!("{:?}", v.map(read)); }
const ARR: [i32; 3] = [10, 20, 30];
const PAIR: (i32, u8) = (7, 8);
struct Named { a: i32 }
const NAMED: Named = Named { a: 77 };
fn neg() -> &'static i32 { &-41 }
fn sum() -> &'static i32 { &(1 + 2 * 20) }
fn cast() -> &'static u64 { &(300i32 as u64) }
fn not() -> &'static bool { &!false }
fn field() -> &'static i32 { &PAIR.0 }
fn sfield() -> &'static i32 { &NAMED.a }
fn index() -> &'static i32 { &ARR[1] }
fn cmp() -> &'static bool { &(3 < 4) }
fn div() -> &'static f64 { &(84.0 / 2.0) }
fn arr() -> &'static [i32] { &[-1, 1 + 1, 3] }
fn opt() -> Option<&'static i32> { Some(&-9) }
fn cbl() -> &'static i32 { &const { 5 + 6 } }
fn autoref() -> std::slice::Iter<'static, i32> { [1 + 1, -2].iter() }
fn main() {
    coroutines();
    let all = (neg(), sum(), cast(), not(), field(), sfield(), index(), cmp(), div(), arr(), opt());
    let more = (cbl(), autoref());
    smash();
    println!("{all:?} {more:?}");
}
