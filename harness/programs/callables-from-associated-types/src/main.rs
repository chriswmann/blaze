//! Calls through fn pointers whose types an associated type or a trait's fn gives, and
//! projections that outlive a region only by a `where` clause the signature implies.

use std::marker::PhantomData;

type R<T> = Result<T, String>;

trait Func {
    type Function;
}
struct Len;
impl Func for Len {
    type Function = fn(&str) -> usize;
}
trait Realize<F: Func> {
    fn realize(self) -> R<F::Function>;
}
fn len(s: &str) -> usize {
    s.len()
}
#[derive(Clone, Copy)]
struct Ty;
impl Realize<Len> for Ty {
    fn realize(self) -> R<fn(&str) -> usize> {
        Ok(len)
    }
}

/// The callee is a fn pointer in a selected impl's associated type.
fn through_associated(ts: &[Ty], names: &[String]) -> R<Vec<usize>> {
    ts.iter().zip(names).map(|(&t, n)| Ok(Realize::<Len>::realize(t)?(n.as_str()))).collect()
}

struct Words<'s>(&'s str);
trait Parse<'r, T> {
    fn parse(&'r mut self) -> T;
}
impl<'r, 's> Parse<'r, usize> for Words<'s> {
    fn parse(&'r mut self) -> usize {
        self.0.len()
    }
}
trait Reader {
    fn read<'r, T>(&'r mut self) -> T
    where
        Self: Parse<'r, T>,
    {
        self.parse()
    }
}
impl Reader for Words<'_> {}

trait Part {
    type Parser<'a>: Reader
    where
        Self: 'a;
    fn parser(&mut self) -> Self::Parser<'_>;
}
trait Source {
    type Part: Part + Send;
    fn parts(&self) -> Vec<Self::Part>;
}
struct Text(String);
impl Part for Text {
    type Parser<'a> = Words<'a>;
    fn parser(&mut self) -> Words<'_> {
        Words(&self.0)
    }
}
struct Texts(Vec<String>);
impl Source for Texts {
    type Part = Text;
    fn parts(&self) -> Vec<Text> {
        self.0.iter().cloned().map(Text).collect()
    }
}

/// `S::Part: 's` is assumed because `Parser<'s>` is declared `where Self: 's`.
fn step<'s, 'r, S: Source>(src: &'r mut <S::Part as Part>::Parser<'s>, out: &'r mut Vec<usize>) -> R<()>
where
    <S::Part as Part>::Parser<'s>: Parse<'r, usize>,
{
    out.push(Reader::read(src));
    Ok(())
}

trait Transport {
    type S: Source;
    type Error: From<String>;
    fn processor<'s>(at: usize) -> R<fn(&mut <<Self::S as Source>::Part as Part>::Parser<'s>, &mut Vec<usize>) -> Result<(), Self::Error>>;
}
struct Plain;
impl Transport for Plain {
    type S = Texts;
    type Error = String;
    fn processor<'s>(_: usize) -> R<fn(&mut Words<'s>, &mut Vec<usize>) -> R<()>> {
        Ok(|src, out| step::<Texts>(src, out))
    }
}

/// The callee is an element of a collected `Vec<_>`; the closure given to `map` returns it.
fn through_collected<X: Transport>(source: &X::S) -> Result<Vec<usize>, X::Error> {
    let mut out = Vec::new();
    for mut part in source.parts() {
        let f: Vec<_> = (0..2).map(|at| X::processor(at)).collect::<R<Vec<_>>>()?;
        let mut parser = part.parser();
        for at in 0..2 {
            f[at](&mut parser, &mut out)?;
        }
    }
    Ok(out)
}

struct Batches<S, X>
where
    S: Source,
    S::Part: 'static,
{
    parts: Option<Vec<S::Part>>,
    kind: PhantomData<X>,
}
impl<S: Source, X> Batches<S, X> {
    /// `S::Part: 'static` is assumed because `Batches<S, X>` is declared `where` it holds.
    fn run(&mut self) -> usize {
        let parts = self.parts.take().unwrap();
        std::thread::spawn(move || parts.into_iter().count()).join().unwrap()
    }
}

fn main() {
    println!("{:?}", through_associated(&[Ty, Ty], &["a".into(), "bcd".into()]));
    let texts = Texts(vec!["xy".into(), "z".into()]);
    println!("{:?}", through_collected::<Plain>(&texts));
    let mut batches = Batches::<Texts, ()> { parts: Some(texts.parts()), kind: PhantomData };
    println!("{}", batches.run());
}
