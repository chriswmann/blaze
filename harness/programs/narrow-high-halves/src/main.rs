//! The high half of a product at each width below 64 bits: `(a * b) >> w` cut to `w` bits, which
//! an optimised build makes one multiply-high. Once, x86-64 took the half above bit 64 for every
//! width, which is zero, so jiff's dates lost the year within the century.

use std::hint::black_box;

macro_rules! high {
    ($name:ident, $narrow:ty, $wide:ty) => {
        #[inline(never)]
        fn $name(a: $narrow, b: $narrow) -> $narrow {
            ((<$wide>::from(a) * <$wide>::from(b)) >> <$narrow>::BITS) as $narrow
        }
    };
}
high!(high_u8, u8, u16);
high!(high_u16, u16, u32);
high!(high_u32, u32, u64);
high!(high_i8, i8, i16);
high!(high_i16, i16, i32);
high!(high_i32, i32, i64);

/// The same by a constant: the shape a date's year is computed by.
#[inline(never)]
fn by_constant(n: u32) -> u32 {
    (2_939_745 * u64::from(n) / 4_294_967_296) as u32
}

/// Neri and Schneider's year and day of the year of a day since 1970-01-01.
#[inline(never)]
fn year(day: i32) -> (u32, u32) {
    let n1 = 4 * (day as u32).wrapping_add(719_468 + 146_097 * 82) + 3;
    let n2 = 4 * ((n1 % 146_097) / 4) + 3;
    let p2 = 2_939_745 * u64::from(n2);
    let of_year = ((p2 % 4_294_967_296) as u32) / 2_939_745 / 4;
    let y = 100 * (n1 / 146_097) + (p2 / 4_294_967_296) as u32;
    (y.wrapping_sub(400 * 82).wrapping_add(u32::from(of_year >= 306)), of_year)
}

/// Each function against the high half worked out in 128 bits the optimiser can't see through.
macro_rules! agree {
    ($f:ident, $t:ty, $values:expr) => {{
        let mut wrong = 0;
        for a in $values {
            for b in $values {
                let whole = black_box(i128::from(a)) * black_box(i128::from(b));
                let want = whole.div_euclid(1i128 << <$t>::BITS) as $t;
                wrong += u32::from($f(black_box(a), black_box(b)) != want);
            }
        }
        println!("{} {wrong}", stringify!($f));
    }};
}

fn main() {
    agree!(high_u8, u8, [0u8, 1, 2, 15, 16, 127, 128, 200, 255]);
    agree!(high_u16, u16, [0u16, 1, 255, 256, 32767, 32768, 50000, 65535]);
    agree!(high_u32, u32, [0u32, 1, 65535, 65536, 105_000, 2_939_745, 0x7fff_ffff, 0x8000_0000, u32::MAX]);
    agree!(high_i8, i8, [0i8, 1, -1, 15, -16, 127, -128, 100, -100]);
    agree!(high_i16, i16, [0i16, 1, -1, 255, -256, 32767, -32768, 1234]);
    agree!(high_i32, i32, [0i32, 1, -1, 65536, -65536, i32::MAX, i32::MIN, 2_939_745]);
    println!("{}", by_constant(black_box(105_000)));
    for day in [0, 11_574, 20_813, 20_833, -57_871] {
        println!("{:?}", year(black_box(day)));
    }
}
