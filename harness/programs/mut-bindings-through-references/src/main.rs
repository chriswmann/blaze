//! `mut` resets a pattern's binding mode to move: `E::A(mut n, ..)` over a `&E` is a copy of the
//! field. Bound as a reference, a `u32` was its own address and a struct was refused.

#[derive(Copy, Clone, Debug)] pub struct Opt { a: Option<(usize, usize)>, flat: bool, k: [u64; 3] }
#[derive(Copy, Clone, Debug)] pub struct Node(pub usize);
pub enum E { A(Node, Vec<u8>), B(Opt, Vec<u8>), C(u32, Vec<u8>), Z }
#[inline(never)] fn a1(e: &E) -> usize { match e { E::A(mut n, v) => { n.0 += v.len(); n.0 } _ => 0 } }
#[inline(never)] fn a2(e: &E) -> usize { match e { E::A(mut n, v) => { if v.len() == 1 { n = Node(7); } n.0 } _ => 0 } }
#[inline(never)] fn b1(e: &E) -> Option<Opt> { match e { E::B(mut n, _) => { n.flat = true; Some(n) } _ => None } }
#[inline(never)] fn b2(e: &E) -> Option<Opt> { match e { E::B(mut n, v) if v.len() == 1 => { n.flat = true; Some(n) } _ => None } }
#[inline(never)] fn b3(e: &E) -> Option<Opt> { if let E::B(mut n, _) = e { n.k[1] = 9; Some(n) } else { None } }
#[inline(never)] fn b4(e: &E) -> Option<Opt> { let E::B(mut n, _) = e else { return None }; n.k[1] = 9; Some(n) }
#[inline(never)] fn c1(e: &E) -> u32 { match e { E::C(mut n, v) => { n += v.len() as u32; n } _ => 0 } }
#[inline(never)] fn d1(e: &(Node, Opt, u8)) -> usize { let (mut n, mut o, mut b) = e; n.0 += 1; o.flat = true; b += 1; n.0 + o.flat as usize + b as usize }
#[inline(never)] fn d2(v: &[(Node, Opt)]) -> usize { let mut s = 0; for (mut n, o) in v { n.0 += 1; s += n.0 + o.k[2] as usize; } s }
#[inline(never)] fn d3(v: &[(Node, Opt)]) -> usize { v.iter().map(|(mut n, mut o)| { n.0 += 1; o.k[0] += 1; n.0 + o.k[0] as usize }).sum() }
mod nested {
    #[derive(Copy, Clone, Debug)] pub struct Opt { a: Option<(usize, usize)>, flat: bool, k: [u64; 3] }
    #[derive(Copy, Clone, Debug, PartialEq)] pub struct Node(pub usize);
    #[derive(Debug)] pub enum IR { Union { inputs: Vec<Node>, options: Opt }, W { function: Node, by: Vec<Node>, order: Option<(Node, Opt)> }, Leaf }
    use IR::*;
    pub fn opt(ar: &[IR], n: Node) -> Option<IR> {
        match &ar[n.0] {
            Union { inputs, mut options } if inputs.iter().any(|n| match &ar[n.0] { Union { options, .. } => !options.flat, _ => false }) => {
                options.flat = true; Some(Union { inputs: inputs.clone(), options })
            }
            _ => None,
        }
    }
    pub fn win(ar: &[IR], n: Node) -> usize {
        match &ar[n.0] { Leaf => 0, W { mut function, by, order } => { let o = order.map(|(n, o)| n.0 + o.k[1] as usize); let t = win(ar, function); if by.len() == 1 { function = by[0]; } t + function.0 * 10 + o.unwrap_or(0) } Union { .. } => 5 }
    }
    pub fn run() {
        let o = Opt { a: None, flat: false, k: [1, 2, 3] };
        let ar = [Leaf, Union { inputs: vec![Node(0)], options: o }, Union { inputs: vec![Node(1)], options: o }, W { function: Node(1), by: vec![Node(2)], order: Some((Node(4), o)) }];
        println!("{:?} {:?} {}", opt(&ar, Node(1)), opt(&ar, Node(2)), win(&ar, Node(3))); let _ = o.a;
    }
}
#[inline(never)] fn p1(e: &mut (u8, F)) -> usize { match &mut e.1 { F::P(_, mut k) => { k += 1; k } _ => 0 } }
pub enum F { P(&'static str, usize), Q }
fn main() {
    nested::run();
    println!("{} {}", p1(&mut (1, F::P("abc", 4))), p1(&mut (1, F::Q)));
    let o = Opt { a: Some((1, 2)), flat: false, k: [1, 2, 3] }; let _ = o.a;
    let (a, b, c) = (E::A(Node(3), vec![1]), E::B(o, vec![1]), E::C(5, vec![1, 2]));
    println!("{} {} {:?} {:?} {:?} {:?} {} {}", a1(&a), a2(&a), b1(&b), b2(&b), b3(&b), b4(&b), c1(&c), a1(&E::Z));
    println!("{} {} {}", d1(&(Node(1), o, 4)), d2(&[(Node(1), o), (Node(2), o)]), d3(&[(Node(1), o), (Node(2), o)]));
}
