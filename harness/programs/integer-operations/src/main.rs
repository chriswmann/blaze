//! Every integer type's operations and casts over its edge values, each row a hash of its results.
//! This file and `expected.txt` are written by `generate.py`, whose integers are exact.
use std::hint::black_box as bb;
const P: u128 = (1 << 61) - 1;
fn h(h: &mut u128, x: u128) { *h = (*h * 1000003 + x % P) % P; }
trait O { fn o(self) -> u128; }
impl O for bool { fn o(self) -> u128 { self as u128 } }
impl<T: O> O for Option<T> { fn o(self) -> u128 { match self { Some(x) => x.o(), None => 77 } } }
impl<T: O, U: O> O for (T, U) { fn o(self) -> u128 { self.0.o().wrapping_mul(3).wrapping_add(self.1.o()) } }

impl O for u8 { fn o(self) -> u128 { self as u128 } }
impl O for i8 { fn o(self) -> u128 { self as i128 as u128 } }
impl O for u16 { fn o(self) -> u128 { self as u128 } }
impl O for i16 { fn o(self) -> u128 { self as i128 as u128 } }
impl O for u32 { fn o(self) -> u128 { self as u128 } }
impl O for i32 { fn o(self) -> u128 { self as i128 as u128 } }
impl O for u64 { fn o(self) -> u128 { self as u128 } }
impl O for i64 { fn o(self) -> u128 { self as i128 as u128 } }
impl O for u128 { fn o(self) -> u128 { self as u128 } }
impl O for i128 { fn o(self) -> u128 { self as i128 as u128 } }
static U8V: &[u8] = &[0, 1, 2, 3, 7, 10, 13, 15, 16, 17, 64, 254, 255];
static I8V: &[i8] = &[-128, -127, -7, -2, -1, 0, 1, 2, 3, 7, 10, 13, 15, 16, 17, 64, 126, 127];
static U16V: &[u16] = &[0, 1, 2, 3, 7, 10, 255, 256, 257, 12816, 16384, 61453, 65534, 65535];
static I16V: &[i16] = &[-32768, -32767, -4083, -7, -2, -1, 0, 1, 2, 3, 7, 10, 255, 256, 257, 12816, 16384, 32766, 32767];
static U32V: &[u32] = &[0, 1, 2, 3, 7, 10, 65535, 65536, 65537, 1073741824, 1985229328, 2343432205, 4294967294, 4294967295];
static I32V: &[i32] = &[-2147483648, -2147483647, -1951535091, -7, -2, -1, 0, 1, 2, 3, 7, 10, 65535, 65536, 65537, 1073741824, 1985229328, 2147483646, 2147483647];
static U64V: &[u64] = &[0, 1, 2, 3, 7, 10, 4294967295, 4294967296, 4294967297, 841592646356824077, 4611686018427387904, 18364758544493064720, 18446744073709551614, 18446744073709551615];
static I64V: &[i64] = &[-9223372036854775808, -9223372036854775807, -81985529216486896, -7, -2, -1, 0, 1, 2, 3, 7, 10, 4294967295, 4294967296, 4294967297, 841592646356824077, 4611686018427387904, 9223372036854775806, 9223372036854775807];
static U128V: &[u128] = &[0, 1, 2, 3, 7, 10, 18446744073709551615, 18446744073709551616, 18446744073709551617, 24197857203266734881846307747534221840, 85070591730234615865843651857942052864, 295990755076957304698920778179902566413, 340282366920938463463374607431768211454, 340282366920938463463374607431768211455];
static I128V: &[i128] = &[-170141183460469231731687303715884105728, -170141183460469231731687303715884105727, -44291611843981158764453829251865645043, -7, -2, -1, 0, 1, 2, 3, 7, 10, 18446744073709551615, 18446744073709551616, 18446744073709551617, 24197857203266734881846307747534221840, 85070591730234615865843651857942052864, 170141183460469231731687303715884105726, 170141183460469231731687303715884105727];
static F32V: &[f32] = &[0.0, 0.5, -0.5, 0.9999999403953552, 1.0, -1.0, 1.5, -1.5, 2.5, 127.5, 128.0, -128.5, -129.0, 255.5, 256.0, 32767.5, 65535.5, 65536.0, 2147483520.0, 2147483648.0, -2147483648.0, 4294967296.0, 9.223371487098962e+18, 9.223372036854776e+18, -9.223372036854776e+18, 1.8446742974197924e+19, 1.8446744073709552e+19, 3.6893488147419103e+19, 3.0000000054977558e+38, -3.0000000054977558e+38, f32::INFINITY, f32::NEG_INFINITY, f32::NAN];
static F64V: &[f64] = &[0.0, 0.5, -0.5, 0.9999999403953552, 1.0, -1.0, 1.5, -1.5, 2.5, 127.5, 128.0, -128.5, -129.0, 255.5, 256.0, 32767.5, 65535.5, 65536.0, 2147483520.0, 2147483648.0, -2147483648.0, 4294967296.0, 9.223371487098962e+18, 9.223372036854776e+18, -9.223372036854776e+18, 1.8446742974197924e+19, 1.8446744073709552e+19, 3.6893488147419103e+19, 3.0000000054977558e+38, -3.0000000054977558e+38, f64::INFINITY, f64::NEG_INFINITY, f64::NAN];
fn m0() {
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("u8 wrapping_add {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("u8 wrapping_sub {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("u8 wrapping_mul {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("u8 checked_add {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("u8 checked_sub {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("u8 checked_mul {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("u8 saturating_add {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("u8 saturating_sub {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("u8 saturating_mul {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("u8 overflowing_mul {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("u8 overflowing_add {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("u8 checked_div {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("u8 checked_rem {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("u8 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("u8 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("u8 abs_diff {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("u8 min {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("u8 max {s}"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("u8 {} {s}", "a < c"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("u8 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("u8 {} {s}", "a == c"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("u8 {} {s}", "a & c"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("u8 {} {s}", "a | c"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("u8 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in U8V { for &c in U8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("u8 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in U8V { for k in 0..11u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("u8 wrapping_shl {s}"); }
{ let mut s = 7; for &a in U8V { for k in 0..11u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("u8 wrapping_shr {s}"); }
{ let mut s = 7; for &a in U8V { for k in 0..11u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("u8 checked_shl {s}"); }
{ let mut s = 7; for &a in U8V { for k in 0..11u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("u8 rotate_left {s}"); }
{ let mut s = 7; for &a in U8V { for k in 0..11u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("u8 rotate_right {s}"); }
{ let mut s = 7; for &a in U8V { for k in 0..11u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("u8 wrapping_pow {s}"); }
{ let mut s = 7; for &a in U8V { for k in 0..11u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("u8 checked_pow {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).leading_zeros().o()); } println!("u8 leading_zeros {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).trailing_zeros().o()); } println!("u8 trailing_zeros {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).count_ones().o()); } println!("u8 count_ones {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).swap_bytes().o()); } println!("u8 swap_bytes {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).reverse_bits().o()); } println!("u8 reverse_bits {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).wrapping_neg().o()); } println!("u8 wrapping_neg {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).leading_ones().o()); } println!("u8 leading_ones {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).isqrt().o()); } println!("u8 isqrt {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).checked_next_power_of_two().o()); } println!("u8 checked_next_power_of_two {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, bb(a).is_power_of_two().o()); } println!("u8 is_power_of_two {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("u8 by 1 {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("u8 by 2 {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("u8 by 3 {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("u8 by 5 {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("u8 by 7 {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("u8 by 10 {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("u8 by 16 {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("u8 by 100 {s}"); }
{ let mut s = 7; for &a in U8V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("u8 by 127 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as u8).o()); } println!("u8 as u8 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as i8).o()); } println!("u8 as i8 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as u16).o()); } println!("u8 as u16 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as i16).o()); } println!("u8 as i16 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as u32).o()); } println!("u8 as u32 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as i32).o()); } println!("u8 as i32 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as u64).o()); } println!("u8 as u64 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as i64).o()); } println!("u8 as i64 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as u128).o()); } println!("u8 as u128 {s}"); }
}
fn m1() {
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as i128).o()); } println!("u8 as i128 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("u8 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as u8).o()); } println!("f32 as u8 {s}"); }
{ let mut s = 7; for &a in U8V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("u8 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as u8).o()); } println!("f64 as u8 {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("i8 wrapping_add {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("i8 wrapping_sub {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("i8 wrapping_mul {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("i8 checked_add {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("i8 checked_sub {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("i8 checked_mul {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("i8 saturating_add {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("i8 saturating_sub {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("i8 saturating_mul {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("i8 overflowing_mul {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("i8 overflowing_add {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("i8 checked_div {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("i8 checked_rem {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("i8 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("i8 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("i8 abs_diff {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("i8 min {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("i8 max {s}"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("i8 {} {s}", "a < c"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("i8 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("i8 {} {s}", "a == c"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("i8 {} {s}", "a & c"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("i8 {} {s}", "a | c"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("i8 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in I8V { for &c in I8V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("i8 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in I8V { for k in 0..11u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("i8 wrapping_shl {s}"); }
{ let mut s = 7; for &a in I8V { for k in 0..11u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("i8 wrapping_shr {s}"); }
{ let mut s = 7; for &a in I8V { for k in 0..11u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("i8 checked_shl {s}"); }
{ let mut s = 7; for &a in I8V { for k in 0..11u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("i8 rotate_left {s}"); }
{ let mut s = 7; for &a in I8V { for k in 0..11u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("i8 rotate_right {s}"); }
{ let mut s = 7; for &a in I8V { for k in 0..11u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("i8 wrapping_pow {s}"); }
{ let mut s = 7; for &a in I8V { for k in 0..11u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("i8 checked_pow {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).leading_zeros().o()); } println!("i8 leading_zeros {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).trailing_zeros().o()); } println!("i8 trailing_zeros {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).count_ones().o()); } println!("i8 count_ones {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).swap_bytes().o()); } println!("i8 swap_bytes {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).reverse_bits().o()); } println!("i8 reverse_bits {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).wrapping_neg().o()); } println!("i8 wrapping_neg {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).leading_ones().o()); } println!("i8 leading_ones {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).wrapping_abs().o()); } println!("i8 wrapping_abs {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).signum().o()); } println!("i8 signum {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, bb(a).unsigned_abs().o()); } println!("i8 unsigned_abs {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("i8 by 1 {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("i8 by 2 {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("i8 by 3 {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("i8 by 5 {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("i8 by 7 {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("i8 by 10 {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("i8 by 16 {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("i8 by 100 {s}"); }
{ let mut s = 7; for &a in I8V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("i8 by 127 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as u8).o()); } println!("i8 as u8 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as i8).o()); } println!("i8 as i8 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as u16).o()); } println!("i8 as u16 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as i16).o()); } println!("i8 as i16 {s}"); }
}
fn m2() {
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as u32).o()); } println!("i8 as u32 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as i32).o()); } println!("i8 as i32 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as u64).o()); } println!("i8 as u64 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as i64).o()); } println!("i8 as i64 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as u128).o()); } println!("i8 as u128 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as i128).o()); } println!("i8 as i128 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("i8 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as i8).o()); } println!("f32 as i8 {s}"); }
{ let mut s = 7; for &a in I8V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("i8 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as i8).o()); } println!("f64 as i8 {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("u16 wrapping_add {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("u16 wrapping_sub {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("u16 wrapping_mul {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("u16 checked_add {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("u16 checked_sub {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("u16 checked_mul {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("u16 saturating_add {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("u16 saturating_sub {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("u16 saturating_mul {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("u16 overflowing_mul {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("u16 overflowing_add {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("u16 checked_div {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("u16 checked_rem {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("u16 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("u16 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("u16 abs_diff {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("u16 min {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("u16 max {s}"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("u16 {} {s}", "a < c"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("u16 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("u16 {} {s}", "a == c"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("u16 {} {s}", "a & c"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("u16 {} {s}", "a | c"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("u16 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in U16V { for &c in U16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("u16 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in U16V { for k in 0..19u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("u16 wrapping_shl {s}"); }
{ let mut s = 7; for &a in U16V { for k in 0..19u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("u16 wrapping_shr {s}"); }
{ let mut s = 7; for &a in U16V { for k in 0..19u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("u16 checked_shl {s}"); }
{ let mut s = 7; for &a in U16V { for k in 0..19u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("u16 rotate_left {s}"); }
{ let mut s = 7; for &a in U16V { for k in 0..19u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("u16 rotate_right {s}"); }
{ let mut s = 7; for &a in U16V { for k in 0..19u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("u16 wrapping_pow {s}"); }
{ let mut s = 7; for &a in U16V { for k in 0..19u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("u16 checked_pow {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).leading_zeros().o()); } println!("u16 leading_zeros {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).trailing_zeros().o()); } println!("u16 trailing_zeros {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).count_ones().o()); } println!("u16 count_ones {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).swap_bytes().o()); } println!("u16 swap_bytes {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).reverse_bits().o()); } println!("u16 reverse_bits {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).wrapping_neg().o()); } println!("u16 wrapping_neg {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).leading_ones().o()); } println!("u16 leading_ones {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).isqrt().o()); } println!("u16 isqrt {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).checked_next_power_of_two().o()); } println!("u16 checked_next_power_of_two {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, bb(a).is_power_of_two().o()); } println!("u16 is_power_of_two {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("u16 by 1 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("u16 by 2 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("u16 by 3 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("u16 by 5 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("u16 by 7 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("u16 by 10 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("u16 by 16 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("u16 by 100 {s}"); }
}
fn m3() {
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("u16 by 127 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 1000, a % 1000).o()); } println!("u16 by 1000 {s}"); }
{ let mut s = 7; for &a in U16V { let a = bb(a); h(&mut s, (a / 10007, a % 10007).o()); } println!("u16 by 10007 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as u8).o()); } println!("u16 as u8 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as i8).o()); } println!("u16 as i8 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as u16).o()); } println!("u16 as u16 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as i16).o()); } println!("u16 as i16 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as u32).o()); } println!("u16 as u32 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as i32).o()); } println!("u16 as i32 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as u64).o()); } println!("u16 as u64 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as i64).o()); } println!("u16 as i64 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as u128).o()); } println!("u16 as u128 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as i128).o()); } println!("u16 as i128 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("u16 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as u16).o()); } println!("f32 as u16 {s}"); }
{ let mut s = 7; for &a in U16V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("u16 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as u16).o()); } println!("f64 as u16 {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("i16 wrapping_add {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("i16 wrapping_sub {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("i16 wrapping_mul {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("i16 checked_add {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("i16 checked_sub {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("i16 checked_mul {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("i16 saturating_add {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("i16 saturating_sub {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("i16 saturating_mul {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("i16 overflowing_mul {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("i16 overflowing_add {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("i16 checked_div {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("i16 checked_rem {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("i16 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("i16 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("i16 abs_diff {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("i16 min {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("i16 max {s}"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("i16 {} {s}", "a < c"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("i16 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("i16 {} {s}", "a == c"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("i16 {} {s}", "a & c"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("i16 {} {s}", "a | c"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("i16 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in I16V { for &c in I16V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("i16 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in I16V { for k in 0..19u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("i16 wrapping_shl {s}"); }
{ let mut s = 7; for &a in I16V { for k in 0..19u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("i16 wrapping_shr {s}"); }
{ let mut s = 7; for &a in I16V { for k in 0..19u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("i16 checked_shl {s}"); }
{ let mut s = 7; for &a in I16V { for k in 0..19u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("i16 rotate_left {s}"); }
{ let mut s = 7; for &a in I16V { for k in 0..19u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("i16 rotate_right {s}"); }
{ let mut s = 7; for &a in I16V { for k in 0..19u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("i16 wrapping_pow {s}"); }
{ let mut s = 7; for &a in I16V { for k in 0..19u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("i16 checked_pow {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).leading_zeros().o()); } println!("i16 leading_zeros {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).trailing_zeros().o()); } println!("i16 trailing_zeros {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).count_ones().o()); } println!("i16 count_ones {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).swap_bytes().o()); } println!("i16 swap_bytes {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).reverse_bits().o()); } println!("i16 reverse_bits {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).wrapping_neg().o()); } println!("i16 wrapping_neg {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).leading_ones().o()); } println!("i16 leading_ones {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).wrapping_abs().o()); } println!("i16 wrapping_abs {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).signum().o()); } println!("i16 signum {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, bb(a).unsigned_abs().o()); } println!("i16 unsigned_abs {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("i16 by 1 {s}"); }
}
fn m4() {
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("i16 by 2 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("i16 by 3 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("i16 by 5 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("i16 by 7 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("i16 by 10 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("i16 by 16 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("i16 by 100 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("i16 by 127 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 1000, a % 1000).o()); } println!("i16 by 1000 {s}"); }
{ let mut s = 7; for &a in I16V { let a = bb(a); h(&mut s, (a / 10007, a % 10007).o()); } println!("i16 by 10007 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as u8).o()); } println!("i16 as u8 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as i8).o()); } println!("i16 as i8 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as u16).o()); } println!("i16 as u16 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as i16).o()); } println!("i16 as i16 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as u32).o()); } println!("i16 as u32 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as i32).o()); } println!("i16 as i32 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as u64).o()); } println!("i16 as u64 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as i64).o()); } println!("i16 as i64 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as u128).o()); } println!("i16 as u128 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as i128).o()); } println!("i16 as i128 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("i16 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as i16).o()); } println!("f32 as i16 {s}"); }
{ let mut s = 7; for &a in I16V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("i16 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as i16).o()); } println!("f64 as i16 {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("u32 wrapping_add {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("u32 wrapping_sub {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("u32 wrapping_mul {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("u32 checked_add {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("u32 checked_sub {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("u32 checked_mul {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("u32 saturating_add {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("u32 saturating_sub {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("u32 saturating_mul {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("u32 overflowing_mul {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("u32 overflowing_add {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("u32 checked_div {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("u32 checked_rem {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("u32 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("u32 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("u32 abs_diff {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("u32 min {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("u32 max {s}"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("u32 {} {s}", "a < c"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("u32 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("u32 {} {s}", "a == c"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("u32 {} {s}", "a & c"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("u32 {} {s}", "a | c"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("u32 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in U32V { for &c in U32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("u32 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in U32V { for k in 0..35u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("u32 wrapping_shl {s}"); }
{ let mut s = 7; for &a in U32V { for k in 0..35u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("u32 wrapping_shr {s}"); }
{ let mut s = 7; for &a in U32V { for k in 0..35u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("u32 checked_shl {s}"); }
{ let mut s = 7; for &a in U32V { for k in 0..35u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("u32 rotate_left {s}"); }
{ let mut s = 7; for &a in U32V { for k in 0..35u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("u32 rotate_right {s}"); }
{ let mut s = 7; for &a in U32V { for k in 0..35u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("u32 wrapping_pow {s}"); }
{ let mut s = 7; for &a in U32V { for k in 0..35u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("u32 checked_pow {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).leading_zeros().o()); } println!("u32 leading_zeros {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).trailing_zeros().o()); } println!("u32 trailing_zeros {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).count_ones().o()); } println!("u32 count_ones {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).swap_bytes().o()); } println!("u32 swap_bytes {s}"); }
}
fn m5() {
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).reverse_bits().o()); } println!("u32 reverse_bits {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).wrapping_neg().o()); } println!("u32 wrapping_neg {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).leading_ones().o()); } println!("u32 leading_ones {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).isqrt().o()); } println!("u32 isqrt {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).checked_next_power_of_two().o()); } println!("u32 checked_next_power_of_two {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, bb(a).is_power_of_two().o()); } println!("u32 is_power_of_two {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("u32 by 1 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("u32 by 2 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("u32 by 3 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("u32 by 5 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("u32 by 7 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("u32 by 10 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("u32 by 16 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("u32 by 100 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("u32 by 127 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 1000, a % 1000).o()); } println!("u32 by 1000 {s}"); }
{ let mut s = 7; for &a in U32V { let a = bb(a); h(&mut s, (a / 10007, a % 10007).o()); } println!("u32 by 10007 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as u8).o()); } println!("u32 as u8 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as i8).o()); } println!("u32 as i8 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as u16).o()); } println!("u32 as u16 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as i16).o()); } println!("u32 as i16 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as u32).o()); } println!("u32 as u32 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as i32).o()); } println!("u32 as i32 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as u64).o()); } println!("u32 as u64 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as i64).o()); } println!("u32 as i64 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as u128).o()); } println!("u32 as u128 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as i128).o()); } println!("u32 as i128 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("u32 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as u32).o()); } println!("f32 as u32 {s}"); }
{ let mut s = 7; for &a in U32V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("u32 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as u32).o()); } println!("f64 as u32 {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("i32 wrapping_add {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("i32 wrapping_sub {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("i32 wrapping_mul {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("i32 checked_add {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("i32 checked_sub {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("i32 checked_mul {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("i32 saturating_add {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("i32 saturating_sub {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("i32 saturating_mul {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("i32 overflowing_mul {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("i32 overflowing_add {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("i32 checked_div {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("i32 checked_rem {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("i32 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("i32 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("i32 abs_diff {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("i32 min {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("i32 max {s}"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("i32 {} {s}", "a < c"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("i32 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("i32 {} {s}", "a == c"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("i32 {} {s}", "a & c"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("i32 {} {s}", "a | c"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("i32 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in I32V { for &c in I32V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("i32 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in I32V { for k in 0..35u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("i32 wrapping_shl {s}"); }
{ let mut s = 7; for &a in I32V { for k in 0..35u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("i32 wrapping_shr {s}"); }
{ let mut s = 7; for &a in I32V { for k in 0..35u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("i32 checked_shl {s}"); }
{ let mut s = 7; for &a in I32V { for k in 0..35u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("i32 rotate_left {s}"); }
}
fn m6() {
{ let mut s = 7; for &a in I32V { for k in 0..35u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("i32 rotate_right {s}"); }
{ let mut s = 7; for &a in I32V { for k in 0..35u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("i32 wrapping_pow {s}"); }
{ let mut s = 7; for &a in I32V { for k in 0..35u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("i32 checked_pow {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).leading_zeros().o()); } println!("i32 leading_zeros {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).trailing_zeros().o()); } println!("i32 trailing_zeros {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).count_ones().o()); } println!("i32 count_ones {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).swap_bytes().o()); } println!("i32 swap_bytes {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).reverse_bits().o()); } println!("i32 reverse_bits {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).wrapping_neg().o()); } println!("i32 wrapping_neg {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).leading_ones().o()); } println!("i32 leading_ones {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).wrapping_abs().o()); } println!("i32 wrapping_abs {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).signum().o()); } println!("i32 signum {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, bb(a).unsigned_abs().o()); } println!("i32 unsigned_abs {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("i32 by 1 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("i32 by 2 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("i32 by 3 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("i32 by 5 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("i32 by 7 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("i32 by 10 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("i32 by 16 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("i32 by 100 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("i32 by 127 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 1000, a % 1000).o()); } println!("i32 by 1000 {s}"); }
{ let mut s = 7; for &a in I32V { let a = bb(a); h(&mut s, (a / 10007, a % 10007).o()); } println!("i32 by 10007 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as u8).o()); } println!("i32 as u8 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as i8).o()); } println!("i32 as i8 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as u16).o()); } println!("i32 as u16 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as i16).o()); } println!("i32 as i16 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as u32).o()); } println!("i32 as u32 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as i32).o()); } println!("i32 as i32 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as u64).o()); } println!("i32 as u64 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as i64).o()); } println!("i32 as i64 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as u128).o()); } println!("i32 as u128 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as i128).o()); } println!("i32 as i128 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("i32 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as i32).o()); } println!("f32 as i32 {s}"); }
{ let mut s = 7; for &a in I32V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("i32 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as i32).o()); } println!("f64 as i32 {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("u64 wrapping_add {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("u64 wrapping_sub {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("u64 wrapping_mul {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("u64 checked_add {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("u64 checked_sub {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("u64 checked_mul {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("u64 saturating_add {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("u64 saturating_sub {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("u64 saturating_mul {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("u64 overflowing_mul {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("u64 overflowing_add {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("u64 checked_div {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("u64 checked_rem {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("u64 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("u64 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("u64 abs_diff {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("u64 min {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("u64 max {s}"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("u64 {} {s}", "a < c"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("u64 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("u64 {} {s}", "a == c"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("u64 {} {s}", "a & c"); }
}
fn m7() {
{ let mut s = 7; for &a in U64V { for &c in U64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("u64 {} {s}", "a | c"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("u64 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in U64V { for &c in U64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("u64 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in U64V { for k in 0..67u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("u64 wrapping_shl {s}"); }
{ let mut s = 7; for &a in U64V { for k in 0..67u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("u64 wrapping_shr {s}"); }
{ let mut s = 7; for &a in U64V { for k in 0..67u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("u64 checked_shl {s}"); }
{ let mut s = 7; for &a in U64V { for k in 0..67u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("u64 rotate_left {s}"); }
{ let mut s = 7; for &a in U64V { for k in 0..67u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("u64 rotate_right {s}"); }
{ let mut s = 7; for &a in U64V { for k in 0..67u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("u64 wrapping_pow {s}"); }
{ let mut s = 7; for &a in U64V { for k in 0..67u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("u64 checked_pow {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).leading_zeros().o()); } println!("u64 leading_zeros {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).trailing_zeros().o()); } println!("u64 trailing_zeros {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).count_ones().o()); } println!("u64 count_ones {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).swap_bytes().o()); } println!("u64 swap_bytes {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).reverse_bits().o()); } println!("u64 reverse_bits {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).wrapping_neg().o()); } println!("u64 wrapping_neg {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).leading_ones().o()); } println!("u64 leading_ones {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).isqrt().o()); } println!("u64 isqrt {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).checked_next_power_of_two().o()); } println!("u64 checked_next_power_of_two {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, bb(a).is_power_of_two().o()); } println!("u64 is_power_of_two {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("u64 by 1 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("u64 by 2 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("u64 by 3 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("u64 by 5 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("u64 by 7 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("u64 by 10 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("u64 by 16 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("u64 by 100 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("u64 by 127 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 1000, a % 1000).o()); } println!("u64 by 1000 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 10007, a % 10007).o()); } println!("u64 by 10007 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 1000000007, a % 1000000007).o()); } println!("u64 by 1000000007 {s}"); }
{ let mut s = 7; for &a in U64V { let a = bb(a); h(&mut s, (a / 2305843009213693951, a % 2305843009213693951).o()); } println!("u64 by 2305843009213693951 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as u8).o()); } println!("u64 as u8 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as i8).o()); } println!("u64 as i8 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as u16).o()); } println!("u64 as u16 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as i16).o()); } println!("u64 as i16 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as u32).o()); } println!("u64 as u32 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as i32).o()); } println!("u64 as i32 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as u64).o()); } println!("u64 as u64 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as i64).o()); } println!("u64 as i64 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as u128).o()); } println!("u64 as u128 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as i128).o()); } println!("u64 as i128 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("u64 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as u64).o()); } println!("f32 as u64 {s}"); }
{ let mut s = 7; for &a in U64V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("u64 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as u64).o()); } println!("f64 as u64 {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("i64 wrapping_add {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("i64 wrapping_sub {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("i64 wrapping_mul {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("i64 checked_add {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("i64 checked_sub {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("i64 checked_mul {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("i64 saturating_add {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("i64 saturating_sub {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("i64 saturating_mul {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("i64 overflowing_mul {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("i64 overflowing_add {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("i64 checked_div {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("i64 checked_rem {s}"); }
}
fn m8() {
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("i64 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("i64 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("i64 abs_diff {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("i64 min {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("i64 max {s}"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("i64 {} {s}", "a < c"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("i64 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("i64 {} {s}", "a == c"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("i64 {} {s}", "a & c"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("i64 {} {s}", "a | c"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("i64 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in I64V { for &c in I64V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("i64 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in I64V { for k in 0..67u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("i64 wrapping_shl {s}"); }
{ let mut s = 7; for &a in I64V { for k in 0..67u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("i64 wrapping_shr {s}"); }
{ let mut s = 7; for &a in I64V { for k in 0..67u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("i64 checked_shl {s}"); }
{ let mut s = 7; for &a in I64V { for k in 0..67u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("i64 rotate_left {s}"); }
{ let mut s = 7; for &a in I64V { for k in 0..67u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("i64 rotate_right {s}"); }
{ let mut s = 7; for &a in I64V { for k in 0..67u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("i64 wrapping_pow {s}"); }
{ let mut s = 7; for &a in I64V { for k in 0..67u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("i64 checked_pow {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).leading_zeros().o()); } println!("i64 leading_zeros {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).trailing_zeros().o()); } println!("i64 trailing_zeros {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).count_ones().o()); } println!("i64 count_ones {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).swap_bytes().o()); } println!("i64 swap_bytes {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).reverse_bits().o()); } println!("i64 reverse_bits {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).wrapping_neg().o()); } println!("i64 wrapping_neg {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).leading_ones().o()); } println!("i64 leading_ones {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).wrapping_abs().o()); } println!("i64 wrapping_abs {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).signum().o()); } println!("i64 signum {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, bb(a).unsigned_abs().o()); } println!("i64 unsigned_abs {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("i64 by 1 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("i64 by 2 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("i64 by 3 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("i64 by 5 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("i64 by 7 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("i64 by 10 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("i64 by 16 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("i64 by 100 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("i64 by 127 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 1000, a % 1000).o()); } println!("i64 by 1000 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 10007, a % 10007).o()); } println!("i64 by 10007 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 1000000007, a % 1000000007).o()); } println!("i64 by 1000000007 {s}"); }
{ let mut s = 7; for &a in I64V { let a = bb(a); h(&mut s, (a / 2305843009213693951, a % 2305843009213693951).o()); } println!("i64 by 2305843009213693951 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as u8).o()); } println!("i64 as u8 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as i8).o()); } println!("i64 as i8 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as u16).o()); } println!("i64 as u16 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as i16).o()); } println!("i64 as i16 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as u32).o()); } println!("i64 as u32 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as i32).o()); } println!("i64 as i32 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as u64).o()); } println!("i64 as u64 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as i64).o()); } println!("i64 as i64 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as u128).o()); } println!("i64 as u128 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as i128).o()); } println!("i64 as i128 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("i64 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as i64).o()); } println!("f32 as i64 {s}"); }
{ let mut s = 7; for &a in I64V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("i64 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as i64).o()); } println!("f64 as i64 {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("u128 wrapping_add {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("u128 wrapping_sub {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("u128 wrapping_mul {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("u128 checked_add {s}"); }
}
fn m9() {
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("u128 checked_sub {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("u128 checked_mul {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("u128 saturating_add {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("u128 saturating_sub {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("u128 saturating_mul {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("u128 overflowing_mul {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("u128 overflowing_add {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("u128 checked_div {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("u128 checked_rem {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("u128 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("u128 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("u128 abs_diff {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("u128 min {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("u128 max {s}"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("u128 {} {s}", "a < c"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("u128 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("u128 {} {s}", "a == c"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("u128 {} {s}", "a & c"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("u128 {} {s}", "a | c"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("u128 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in U128V { for &c in U128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("u128 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in U128V { for k in 0..131u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("u128 wrapping_shl {s}"); }
{ let mut s = 7; for &a in U128V { for k in 0..131u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("u128 wrapping_shr {s}"); }
{ let mut s = 7; for &a in U128V { for k in 0..131u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("u128 checked_shl {s}"); }
{ let mut s = 7; for &a in U128V { for k in 0..131u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("u128 rotate_left {s}"); }
{ let mut s = 7; for &a in U128V { for k in 0..131u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("u128 rotate_right {s}"); }
{ let mut s = 7; for &a in U128V { for k in 0..131u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("u128 wrapping_pow {s}"); }
{ let mut s = 7; for &a in U128V { for k in 0..131u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("u128 checked_pow {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).leading_zeros().o()); } println!("u128 leading_zeros {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).trailing_zeros().o()); } println!("u128 trailing_zeros {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).count_ones().o()); } println!("u128 count_ones {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).swap_bytes().o()); } println!("u128 swap_bytes {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).reverse_bits().o()); } println!("u128 reverse_bits {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).wrapping_neg().o()); } println!("u128 wrapping_neg {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).leading_ones().o()); } println!("u128 leading_ones {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).isqrt().o()); } println!("u128 isqrt {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).checked_next_power_of_two().o()); } println!("u128 checked_next_power_of_two {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, bb(a).is_power_of_two().o()); } println!("u128 is_power_of_two {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("u128 by 1 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("u128 by 2 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("u128 by 3 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("u128 by 5 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("u128 by 7 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("u128 by 10 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("u128 by 16 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("u128 by 100 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("u128 by 127 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 1000, a % 1000).o()); } println!("u128 by 1000 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 10007, a % 10007).o()); } println!("u128 by 10007 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 1000000007, a % 1000000007).o()); } println!("u128 by 1000000007 {s}"); }
{ let mut s = 7; for &a in U128V { let a = bb(a); h(&mut s, (a / 2305843009213693951, a % 2305843009213693951).o()); } println!("u128 by 2305843009213693951 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as u8).o()); } println!("u128 as u8 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as i8).o()); } println!("u128 as i8 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as u16).o()); } println!("u128 as u16 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as i16).o()); } println!("u128 as i16 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as u32).o()); } println!("u128 as u32 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as i32).o()); } println!("u128 as i32 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as u64).o()); } println!("u128 as u64 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as i64).o()); } println!("u128 as i64 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as u128).o()); } println!("u128 as u128 {s}"); }
}
fn m10() {
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as i128).o()); } println!("u128 as i128 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("u128 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as u128).o()); } println!("f32 as u128 {s}"); }
{ let mut s = 7; for &a in U128V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("u128 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as u128).o()); } println!("f64 as u128 {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).wrapping_add(bb(c)).o()); } } println!("i128 wrapping_add {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).wrapping_sub(bb(c)).o()); } } println!("i128 wrapping_sub {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).wrapping_mul(bb(c)).o()); } } println!("i128 wrapping_mul {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).checked_add(bb(c)).o()); } } println!("i128 checked_add {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).checked_sub(bb(c)).o()); } } println!("i128 checked_sub {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).checked_mul(bb(c)).o()); } } println!("i128 checked_mul {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).saturating_add(bb(c)).o()); } } println!("i128 saturating_add {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).saturating_sub(bb(c)).o()); } } println!("i128 saturating_sub {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).saturating_mul(bb(c)).o()); } } println!("i128 saturating_mul {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).overflowing_mul(bb(c)).o()); } } println!("i128 overflowing_mul {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).overflowing_add(bb(c)).o()); } } println!("i128 overflowing_add {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).checked_div(bb(c)).o()); } } println!("i128 checked_div {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).checked_rem(bb(c)).o()); } } println!("i128 checked_rem {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).checked_div_euclid(bb(c)).o()); } } println!("i128 checked_div_euclid {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).checked_rem_euclid(bb(c)).o()); } } println!("i128 checked_rem_euclid {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).abs_diff(bb(c)).o()); } } println!("i128 abs_diff {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).min(bb(c)).o()); } } println!("i128 min {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { h(&mut s, bb(a).max(bb(c)).o()); } } println!("i128 max {s}"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a < c).o()); } } println!("i128 {} {s}", "a < c"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a <= c).o()); } } println!("i128 {} {s}", "a <= c"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a == c).o()); } } println!("i128 {} {s}", "a == c"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a & c).o()); } } println!("i128 {} {s}", "a & c"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a | c).o()); } } println!("i128 {} {s}", "a | c"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (a ^ c).o()); } } println!("i128 {} {s}", "a ^ c"); }
{ let mut s = 7; for &a in I128V { for &c in I128V { let (a, c) = (bb(a), bb(c)); h(&mut s, (if a > c { a } else { !c }).o()); } } println!("i128 {} {s}", "if a > c { a } else { !c }"); }
{ let mut s = 7; for &a in I128V { for k in 0..131u32 { h(&mut s, bb(a).wrapping_shl(bb(k)).o()); } } println!("i128 wrapping_shl {s}"); }
{ let mut s = 7; for &a in I128V { for k in 0..131u32 { h(&mut s, bb(a).wrapping_shr(bb(k)).o()); } } println!("i128 wrapping_shr {s}"); }
{ let mut s = 7; for &a in I128V { for k in 0..131u32 { h(&mut s, bb(a).checked_shl(bb(k)).o()); } } println!("i128 checked_shl {s}"); }
{ let mut s = 7; for &a in I128V { for k in 0..131u32 { h(&mut s, bb(a).rotate_left(bb(k)).o()); } } println!("i128 rotate_left {s}"); }
{ let mut s = 7; for &a in I128V { for k in 0..131u32 { h(&mut s, bb(a).rotate_right(bb(k)).o()); } } println!("i128 rotate_right {s}"); }
{ let mut s = 7; for &a in I128V { for k in 0..131u32 { h(&mut s, bb(a).wrapping_pow(bb(k)).o()); } } println!("i128 wrapping_pow {s}"); }
{ let mut s = 7; for &a in I128V { for k in 0..131u32 { h(&mut s, bb(a).checked_pow(bb(k)).o()); } } println!("i128 checked_pow {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).leading_zeros().o()); } println!("i128 leading_zeros {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).trailing_zeros().o()); } println!("i128 trailing_zeros {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).count_ones().o()); } println!("i128 count_ones {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).swap_bytes().o()); } println!("i128 swap_bytes {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).reverse_bits().o()); } println!("i128 reverse_bits {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).wrapping_neg().o()); } println!("i128 wrapping_neg {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).leading_ones().o()); } println!("i128 leading_ones {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).wrapping_abs().o()); } println!("i128 wrapping_abs {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).signum().o()); } println!("i128 signum {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, bb(a).unsigned_abs().o()); } println!("i128 unsigned_abs {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 1, a % 1).o()); } println!("i128 by 1 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 2, a % 2).o()); } println!("i128 by 2 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 3, a % 3).o()); } println!("i128 by 3 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 5, a % 5).o()); } println!("i128 by 5 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 7, a % 7).o()); } println!("i128 by 7 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 10, a % 10).o()); } println!("i128 by 10 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 16, a % 16).o()); } println!("i128 by 16 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 100, a % 100).o()); } println!("i128 by 100 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 127, a % 127).o()); } println!("i128 by 127 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 1000, a % 1000).o()); } println!("i128 by 1000 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 10007, a % 10007).o()); } println!("i128 by 10007 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 1000000007, a % 1000000007).o()); } println!("i128 by 1000000007 {s}"); }
{ let mut s = 7; for &a in I128V { let a = bb(a); h(&mut s, (a / 2305843009213693951, a % 2305843009213693951).o()); } println!("i128 by 2305843009213693951 {s}"); }
}
fn m11() {
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as u8).o()); } println!("i128 as u8 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as i8).o()); } println!("i128 as i8 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as u16).o()); } println!("i128 as u16 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as i16).o()); } println!("i128 as i16 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as u32).o()); } println!("i128 as u32 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as i32).o()); } println!("i128 as i32 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as u64).o()); } println!("i128 as u64 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as i64).o()); } println!("i128 as i64 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as u128).o()); } println!("i128 as u128 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as i128).o()); } println!("i128 as i128 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as f32).to_bits().o()); } println!("i128 as f32 {s}"); }
{ let mut s = 7; for &a in F32V { h(&mut s, (bb(a) as i128).o()); } println!("f32 as i128 {s}"); }
{ let mut s = 7; for &a in I128V { h(&mut s, (bb(a) as f64).to_bits().o()); } println!("i128 as f64 {s}"); }
{ let mut s = 7; for &a in F64V { h(&mut s, (bb(a) as i128).o()); } println!("f64 as i128 {s}"); }
}
fn main() { m0(); m1(); m2(); m3(); m4(); m5(); m6(); m7(); m8(); m9(); m10(); m11(); }
