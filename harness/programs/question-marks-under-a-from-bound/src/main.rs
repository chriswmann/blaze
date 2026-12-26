// `?` on a `Poll` and a `Result` whose error type has two candidates in scope: the bound
// `X: From<Y>` and core's `From<T> for T`.
use std::task::Poll;
trait Try { type Ok; type Error; }
type Next<A> = Poll<Option<Result<<A as Try>::Ok, <A as Try>::Error>>>;
struct Outer; struct Inner;
#[derive(Debug)] struct Low(u8);
#[derive(Debug)] struct High(u8);
impl From<Low> for High { fn from(l: Low) -> High { High(l.0 + 100) } }
impl Try for Outer { type Ok = Inner; type Error = Low; }
impl Try for Inner { type Ok = u8; type Error = High; }
fn next<S>(p: Next<S::Ok>, q: Poll<Result<u8, S::Error>>) -> Next<S::Ok> where S: Try, S::Ok: Try, <S::Ok as Try>::Error: From<S::Error> {
    let first = p?;
    let second = q?;
    if second.is_ready() { return first.map(|x| x.map(Ok)); }
    Poll::Pending
}
fn plain<X, Y>(p: Result<u8, X>, q: Result<u8, Y>) -> Result<u8, X> where X: From<Y> { Ok(p? + q?) }
fn main() {
    println!("{:?}", next::<Outer>(Poll::Ready(Some(Ok(1))), Poll::Ready(Ok(2))));
    println!("{:?}", next::<Outer>(Poll::Ready(Some(Err(High(3)))), Poll::Ready(Ok(2))));
    println!("{:?}", next::<Outer>(Poll::Ready(None), Poll::Ready(Err(Low(4)))));
    println!("{:?}", next::<Outer>(Poll::Ready(None), Poll::Pending));
    println!("{:?} {:?} {:?}", plain::<High, Low>(Ok(1), Ok(2)), plain::<High, Low>(Err(High(1)), Ok(2)), plain::<High, Low>(Ok(1), Err(Low(2))));
}
