//! Float operations over edge values, each row a hash of its results' bits (a NaN's counted as one).
//! This file and `expected.txt` are written by `generate.py`.
use std::cmp::Ordering;
use std::hint::black_box as bb;
const P: u128 = (1 << 61) - 1;
fn h(h: &mut u128, x: u128) { *h = (*h * 1000003 + x % P) % P; }
trait O { fn o(self) -> u128; }
impl O for bool { fn o(self) -> u128 { self as u128 } }
impl O for f32 { fn o(self) -> u128 { if self.is_nan() { 1 } else { self.to_bits() as u128 } } }
impl O for f64 { fn o(self) -> u128 { if self.is_nan() { 1 } else { self.to_bits() as u128 } } }
impl O for Option<Ordering> { fn o(self) -> u128 { match self { None => 9, Some(x) => (x as i8 + 5) as u128 } } }
static F32V: &[f32] = &[f32::from_bits(0x0), f32::from_bits(0x80000000), f32::from_bits(0x3f000000), f32::from_bits(0xbf000000), f32::from_bits(0x3f800000), f32::from_bits(0xbf800000), f32::from_bits(0x3fc00000), f32::from_bits(0xbfc00000), f32::from_bits(0x40200000), f32::from_bits(0xc0200000), f32::from_bits(0x40400000), f32::from_bits(0x3dcccccd), f32::from_bits(0xbdcccccd), f32::from_bits(0x3a83126f), f32::from_bits(0x40e80000), f32::from_bits(0x501502f9), f32::from_bits(0xd01502f9), f32::from_bits(0x4affffff), f32::from_bits(0x4b000000), f32::from_bits(0xcb000001), f32::from_bits(0x59800000), f32::from_bits(0x5a000000), f32::from_bits(0x800000), f32::from_bits(0x1), f32::from_bits(0x80000001), f32::from_bits(0x7f7fffff), f32::from_bits(0xff7fffff), f32::from_bits(0x7f800000), f32::from_bits(0xff800000), f32::from_bits(0x47f12065), f32::from_bits(0xc7c0e6b7)];
static F64V: &[f64] = &[f64::from_bits(0x0), f64::from_bits(0x8000000000000000), f64::from_bits(0x3fe0000000000000), f64::from_bits(0xbfe0000000000000), f64::from_bits(0x3fdfffffffffffff), f64::from_bits(0x3ff0000000000000), f64::from_bits(0xbff0000000000000), f64::from_bits(0x3ff8000000000000), f64::from_bits(0xbff8000000000000), f64::from_bits(0x4004000000000000), f64::from_bits(0xc004000000000000), f64::from_bits(0x4008000000000000), f64::from_bits(0x3fb999999999999a), f64::from_bits(0xbfb999999999999a), f64::from_bits(0x3f50624dd2f1a9fc), f64::from_bits(0x401d000000000000), f64::from_bits(0x4202a05f20000000), f64::from_bits(0xc202a05f20000000), f64::from_bits(0x415fffffe0000000), f64::from_bits(0x4160000000000000), f64::from_bits(0xc160000020000000), f64::from_bits(0x432fffffffffffff), f64::from_bits(0x4330000000000000), f64::from_bits(0x4340000000000000), f64::from_bits(0x380fffffff9fdba8), f64::from_bits(0x3696d601ad376ab9), f64::from_bits(0xb696d601ad376ab9), f64::from_bits(0x10000000000000), f64::from_bits(0x1), f64::from_bits(0x47efffffe0000000), f64::from_bits(0xc7efffffe0000000), f64::from_bits(0x7e37e43c8800759c), f64::from_bits(0xfe37e43c8800759c), f64::from_bits(0x7fefffffffffffff), f64::from_bits(0x40fe240c9fbe76c9), f64::from_bits(0xc0f81cd6e9e1b08a), f64::from_bits(0x7ff0000000000000), f64::from_bits(0xfff0000000000000)];
fn part0() {
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a + b).o()); } } println!("f32 add {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a - b).o()); } } println!("f32 sub {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a * b).o()); } } println!("f32 mul {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a / b).o()); } } println!("f32 div {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a % b).o()); } } println!("f32 rem {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { for &c in F32V { let a = bb(a); let b = bb(b); let c = bb(c); h(&mut s, (a.mul_add(b, c)).o()); } } } println!("f32 mul_add {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a.copysign(b)).o()); } } println!("f32 copysign {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a.min(b) + 0.0).o()); } } println!("f32 min {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a.max(b) + 0.0).o()); } } println!("f32 max {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a < b).o()); } } println!("f32 < {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (!(a < b)).o()); } } println!("f32 not < {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (if a < b { a } else { b }).o()); } } println!("f32 select < {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a <= b).o()); } } println!("f32 <= {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (!(a <= b)).o()); } } println!("f32 not <= {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (if a <= b { a } else { b }).o()); } } println!("f32 select <= {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a > b).o()); } } println!("f32 > {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (!(a > b)).o()); } } println!("f32 not > {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (if a > b { a } else { b }).o()); } } println!("f32 select > {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a >= b).o()); } } println!("f32 >= {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (!(a >= b)).o()); } } println!("f32 not >= {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (if a >= b { a } else { b }).o()); } } println!("f32 select >= {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a == b).o()); } } println!("f32 == {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (!(a == b)).o()); } } println!("f32 not == {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (if a == b { a } else { b }).o()); } } println!("f32 select == {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a != b).o()); } } println!("f32 != {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (!(a != b)).o()); } } println!("f32 not != {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (if a != b { a } else { b }).o()); } } println!("f32 select != {s}"); }
{ let mut s = 7; for &a in F32V { for &b in F32V { let a = bb(a); let b = bb(b); h(&mut s, (a.partial_cmp(&b)).o()); } } println!("f32 partial_cmp {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (-a).o()); } println!("f32 neg {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.abs()).o()); } println!("f32 abs {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.sqrt()).o()); } println!("f32 sqrt {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.floor()).o()); } println!("f32 floor {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.ceil()).o()); } println!("f32 ceil {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.trunc()).o()); } println!("f32 trunc {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.round()).o()); } println!("f32 round {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.round_ties_even()).o()); } println!("f32 round_ties_even {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.fract()).o()); } println!("f32 fract {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.recip()).o()); } println!("f32 recip {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (!a.is_nan() && a.is_sign_negative()).o()); } println!("f32 is_sign_negative {s}"); }
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, (a.is_normal()).o()); } println!("f32 is_normal {s}"); }
}
fn part1() {
{ let mut s = 7; for &a in F32V { let a = bb(a); h(&mut s, ((a as f64) as f32).o()); } println!("f32 through f64 {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a + b).o()); } } println!("f64 add {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a - b).o()); } } println!("f64 sub {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a * b).o()); } } println!("f64 mul {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a / b).o()); } } println!("f64 div {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a % b).o()); } } println!("f64 rem {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { for &c in F64V { let a = bb(a); let b = bb(b); let c = bb(c); h(&mut s, (a.mul_add(b, c)).o()); } } } println!("f64 mul_add {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a.copysign(b)).o()); } } println!("f64 copysign {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a.min(b) + 0.0).o()); } } println!("f64 min {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a.max(b) + 0.0).o()); } } println!("f64 max {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a < b).o()); } } println!("f64 < {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (!(a < b)).o()); } } println!("f64 not < {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (if a < b { a } else { b }).o()); } } println!("f64 select < {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a <= b).o()); } } println!("f64 <= {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (!(a <= b)).o()); } } println!("f64 not <= {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (if a <= b { a } else { b }).o()); } } println!("f64 select <= {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a > b).o()); } } println!("f64 > {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (!(a > b)).o()); } } println!("f64 not > {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (if a > b { a } else { b }).o()); } } println!("f64 select > {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a >= b).o()); } } println!("f64 >= {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (!(a >= b)).o()); } } println!("f64 not >= {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (if a >= b { a } else { b }).o()); } } println!("f64 select >= {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a == b).o()); } } println!("f64 == {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (!(a == b)).o()); } } println!("f64 not == {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (if a == b { a } else { b }).o()); } } println!("f64 select == {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a != b).o()); } } println!("f64 != {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (!(a != b)).o()); } } println!("f64 not != {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (if a != b { a } else { b }).o()); } } println!("f64 select != {s}"); }
{ let mut s = 7; for &a in F64V { for &b in F64V { let a = bb(a); let b = bb(b); h(&mut s, (a.partial_cmp(&b)).o()); } } println!("f64 partial_cmp {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (-a).o()); } println!("f64 neg {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.abs()).o()); } println!("f64 abs {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.sqrt()).o()); } println!("f64 sqrt {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.floor()).o()); } println!("f64 floor {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.ceil()).o()); } println!("f64 ceil {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.trunc()).o()); } println!("f64 trunc {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.round()).o()); } println!("f64 round {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.round_ties_even()).o()); } println!("f64 round_ties_even {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.fract()).o()); } println!("f64 fract {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.recip()).o()); } println!("f64 recip {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (!a.is_nan() && a.is_sign_negative()).o()); } println!("f64 is_sign_negative {s}"); }
}
fn part2() {
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, (a.is_normal()).o()); } println!("f64 is_normal {s}"); }
{ let mut s = 7; for &a in F64V { let a = bb(a); h(&mut s, ((a as f32) as f64).o()); } println!("f64 through f32 {s}"); }
}
fn main() { part0(); part1(); part2(); }
