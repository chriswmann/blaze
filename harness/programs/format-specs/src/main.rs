// Precisions: `.` alone, `.name$`, and `.*` after a named argument.
use std::{fmt::LowerExp, io::Write};
trait Ser { fn go(&mut self, b: &mut Vec<u8>); }
struct Im<F, I>(F, I);
impl<'a, T: 'a, F: FnMut(&T, &mut Vec<u8>), I: Iterator<Item = &'a T>> Ser for Im<F, I> { fn go(&mut self, b: &mut Vec<u8>) { while let Some(x) = self.1.next() { (self.0)(x, b); b.push(b' '); } } }
fn mk<'a, T: 'a, F: FnMut(&T, &mut Vec<u8>), I: Iterator<Item = &'a T>>(f: F, i: I) -> impl Ser { Im(f, i) }
fn sci<I: LowerExp>(a: &[I]) -> impl Ser + '_ {
    let f = move |item: &I, buf: &mut Vec<u8>| { let _ = write!(buf, "{item:.e}"); };
    mk(f, a.iter())
}
fn prec<I: LowerExp>(a: &[I], p: usize) -> impl Ser + '_ {
    let f = move |item: &I, buf: &mut Vec<u8>| { let _ = write!(buf, "{item:.p$e}|{item:.*e}|{:.}|{:5.}|", p, 1.5, 2.5); };
    mk(f, a.iter())
}
fn main() {
    let mut b = Vec::new();
    sci(&[1.5f64, 12345.678, 0.0]).go(&mut b); sci(&[1500u32]).go(&mut b); prec(&[1.25f32], 1).go(&mut b);
    println!("{}", String::from_utf8(b).unwrap().trim_end());
}
