//! Items of a block whose bodies call a `macro_rules!` written before them in the block, or in one
//! around it (matrixmultiply's `kernel_x86_avx`: `const PERM32_2301: i32 = permute_mask!(..)`).

macro_rules! before { ($e:expr) => { $e + 1 } }
macro_rules! shade { () => { 100 } }
macro_rules! writes { ($v:expr) => {{ macro_rules! inner { ($e:expr) => { $e * $v } } const W: i32 = inner!(7); W }} }
fn same() -> i32 { macro_rules! a { ($e:expr) => { $e + 1 } } const C: i32 = a!(1); C }
fn nested() -> i32 { macro_rules! a { ($e:expr) => { $e + 1 } } { const C: i32 = a!(2); C } }
fn module() -> i32 { const C: i32 = before!(3); C }
fn local_fn() -> i32 {
    macro_rules! a { ($e:expr) => { $e + 1 } }
    fn f() -> i32 { a!(4) }
    { fn g() -> i32 { const D: i32 = a!(40); D } f() + g() }
}
fn only_block() -> i32 { let x = { macro_rules! a { ($e:expr) => { $e + 1 } } const C: i32 = a!(5); C }; x }
fn repeat() -> usize { macro_rules! a { ($e:expr) => { $e + 1 } } [0u8; a!(6)].len() }
fn shadow() -> i32 {
    macro_rules! a { ($e:expr) => { $e + 1 } }
    const C: i32 = a!(1);
    macro_rules! a { ($e:expr) => { $e + 2 } }
    { const D: i32 = a!(1); { macro_rules! a { ($e:expr) => { $e + 3 } } const E: i32 = a!(1); C * 100 + D * 10 + E } }
}
fn after() -> i32 {
    let first = { const F: i32 = shade!(); F };
    macro_rules! shade { () => { 1 } }
    const G: i32 = shade!();
    first + G
}
fn len() -> usize {
    const N: usize = 2;
    macro_rules! a { ($e:expr) => { $e + 1 } }
    if N > 0 { const D: usize = a!(N); [0u8; D].len() } else { 0 }
}
fn statics() -> &'static str {
    macro_rules! name { ($n:ident) => { concat!("s-", stringify!($n)) } }
    static S: &str = name!(x);
    S
}
fn main() {
    println!("{} {} {} {} {}", same(), nested(), module(), local_fn(), only_block());
    println!("{} {} {} {} {} {}", repeat(), shadow(), after(), len(), statics(), writes!(6));
}
