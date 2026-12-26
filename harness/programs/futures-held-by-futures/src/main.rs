// A boxed `Send` stream whose state holds a caller's future, borrowed text and all.
use std::{future::Future, pin::{pin, Pin}, task::{Context, Poll, Waker}, borrow::Cow};
trait Stream { type Item; fn next(self: Pin<&mut Self>, c: &mut Context<'_>) -> Poll<Option<Self::Item>>; }
type BoxS<T> = Pin<Box<dyn Stream<Item = T> + Send + 'static>>;
trait Ext: Stream { fn boxed(self) -> BoxS<Self::Item> where Self: Sized + Send + 'static { Box::pin(self) } }
impl<S: Stream> Ext for S {}
struct Unfold<T, F, Fut> { f: F, st: Option<T>, fut: Option<Pin<Box<Fut>>> }
impl<T, F, Fut> Unpin for Unfold<T, F, Fut> {}
fn unfold<T, F, Fut, I>(t: T, f: F) -> Unfold<T, F, Fut> where F: FnMut(T) -> Fut, Fut: Future<Output = Option<(I, T)>> { Unfold { f, st: Some(t), fut: None } }
impl<T, F, Fut, I> Stream for Unfold<T, F, Fut> where F: FnMut(T) -> Fut, Fut: Future<Output = Option<(I, T)>> {
    type Item = I;
    fn next(mut self: Pin<&mut Self>, c: &mut Context<'_>) -> Poll<Option<I>> {
        let me = &mut *self;
        if let Some(t) = me.st.take() { me.fut = Some(Box::pin((me.f)(t))); }
        let Some(fut) = me.fut.as_mut() else { return Poll::Ready(None) };
        match fut.as_mut().poll(c) { Poll::Pending => Poll::Pending, Poll::Ready(None) => { me.fut = None; Poll::Ready(None) } Poll::Ready(Some((i, t))) => { me.st = Some(t); me.fut = None; Poll::Ready(Some(i)) } }
    }
}
type Res<T> = Result<T, String>;
fn paginated<F, Fut, S, T, C>(client: C, state: S, op: F) -> impl Stream<Item = Res<T>>
where C: Clone, F: Fn(C, S, Option<String>) -> Fut + Copy, Fut: Future<Output = Res<(T, S, Option<String>)>> {
    enum P<T> { Start(T), More(T, String), Done }
    unfold(P::Start(state), move |state| {
        let client = client.clone();
        async move {
            let (s, tok) = match state { P::Start(s) => (s, None), P::More(s, t) if !t.is_empty() => (s, Some(t)), _ => { return None; } };
            let (r, s, c) = match op(client, s, tok).await { Ok(r) => r, Err(e) => return Some((Err(e), P::Done)) };
            let n = match c { Some(t) => P::More(s, t), None => P::Done };
            Some((Ok(r), n))
        }
    })
}
#[derive(Default)] struct Opt { off: Option<String>, del: Option<Cow<'static, str>>, tok: Option<String> }
type BF<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
trait Client: Send + Sync + 'static { fn req<'a, 'b, 'c>(&'a self, p: Option<&'b str>, o: Opt) -> BF<'c, Res<(u32, Option<String>)>> where 'a: 'c, 'b: 'c, Self: 'c; }
#[derive(Clone)] struct Cl(u32);
impl Client for Cl { fn req<'a, 'b, 'c>(&'a self, p: Option<&'b str>, o: Opt) -> BF<'c, Res<(u32, Option<String>)>> where 'a: 'c, 'b: 'c, Self: 'c { Box::pin(async move { println!("{p:?} {:?} {:?} {:?}", o.off, o.del, o.tok); let k = o.tok.map_or(0, |t| t.len() as u32); if k > 2 { return Err("end".into()); } Ok((self.0 + k, Some("x".repeat(k as usize + 1)))) }) } }
trait ListExt: Client { fn list(&self, prefix: Option<&str>, d: bool, off: Option<&str>) -> BoxS<Res<u32>>; }
impl<T: Client + Clone> ListExt for T {
    fn list(&self, prefix: Option<&str>, d: bool, off: Option<&str>) -> BoxS<Res<u32>> {
        let off = off.map(|x| x.to_string());
        let prefix = prefix.filter(|x| !x.is_empty()).map(|p| format!("{p}/"));
        paginated(self.clone(), (prefix, off), move |client, (prefix, off), tok| async move {
            let r = client.req(prefix.as_deref(), Opt { off: off.clone(), del: d.then_some(Cow::Borrowed("/")), tok, ..Default::default() }).await?;
            Ok((r.0, (prefix, off), r.1))
        }).boxed()
    }
}
fn main() {
    let mut s = Cl(10).list(Some("a"), true, Some("o"));
    let mut c = Context::from_waker(Waker::noop());
    let _ = pin!(());
    while let Poll::Ready(Some(x)) = s.as_mut().next(&mut c) { println!("{x:?}"); }
}
