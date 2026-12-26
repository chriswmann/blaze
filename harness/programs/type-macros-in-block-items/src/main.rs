//! A macro call as the type of an item declared in a body: written there, and written by a macro
//! whose `$crate` names the call's path (bitvec's `bits!`: `static DATA: $crate::BitArr!(..)`).

use std::sync::atomic::{AtomicU32, Ordering};

struct Bits<A, O>(A, std::marker::PhantomData<O>);
struct Msb0;

macro_rules! bit_arr {
    (for $len:expr, in $store:ty, $order:ty) => { $crate::Bits::<[$store; $crate::elts::<$store>($len)], $order> };
    (for $len:expr) => { $crate::bit_arr!(for $len, in u8, Msb0) };
}
use bit_arr;
macro_rules! count {
    () => { 0 };
    ($a:expr $(, $rest:expr)*) => { 1 + $crate::count!($($rest),*) };
}
use count;
const fn elts<T>(bits: usize) -> usize {
    bits.div_ceil(size_of::<T>() * 8)
}
macro_rules! bits {
    (static $store:ident, $order:ident; $($val:expr),*) => {{
        const BITS: usize = $crate::count!($($val),*);
        static DATA: $crate::bit_arr!(for BITS, in $store, $order) = $crate::Bits([$($val),*].len() as $store, std::marker::PhantomData).fill();
        (&DATA.0, BITS)
    }};
}
impl Bits<u16, Msb0> {
    const fn fill<const N: usize>(self) -> Bits<[u16; N], Msb0> {
        Bits([self.0; N], std::marker::PhantomData)
    }
}
macro_rules! word { () => { u32 } }

fn next() -> u32 {
    static NEXT: std::sync::atomic::AtomicU32 = AtomicU32::new(40);
    const STEP: word!() = 2;
    static TABLE: [word!(); 2] = [STEP, 5];
    NEXT.fetch_add(TABLE[0], Ordering::Relaxed) + TABLE[1]
}

fn main() {
    println!("{:?}", bits![static u16, Msb0; 1, 0, 0]);
    println!("{:?}", bits![static u16, Msb0; 1, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
    println!("{} {}", next(), next());
    static BY_LEN: bit_arr!(for 12) = Bits([9; 2], std::marker::PhantomData);
    println!("{:?}", BY_LEN.0);
    fn local(x: word!()) -> word!() { x + 1 }
    struct Local { field: word!() }
    println!("{} {}", local(4), Local { field: 6 }.field);
}
