// Written by generate.py. On a machine without the features only the definitions run.
use std::arch::x86_64::*;
fn v(x: [u32; 16]) -> __m512i { unsafe { std::mem::transmute(x) } }
fn next(s: &mut u64) -> u32 { *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (*s >> 32) as u32 }
fn ternary(t: u32, a: [u32; 16], b: [u32; 16], c: [u32; 16]) -> [u32; 16] {
    let mut out = [0u32; 16];
    for i in 0..16 { for k in 0..32 {
        let at = (a[i] >> k & 1) << 2 | (b[i] >> k & 1) << 1 | (c[i] >> k & 1);
        out[i] |= (t >> at & 1) << k;
    } }
    out
}
fn bytes(x: [u32; 16]) -> [u8; 64] { unsafe { std::mem::transmute(x) } }
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn check(a: [u32; 16], b: [u32; 16], c: [u32; 16]) -> u32 {
    let mut bad = 0;
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<0>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(0, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<1>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(1, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<30>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(30, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<105>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(105, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<128>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(128, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<150>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(150, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<202>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(202, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<232>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(232, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<254>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(254, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<255>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(255, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<60>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(60, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<90>(v(a), v(b), v(c)));
    bad += u32::from(r != ternary(90, a, b, c));
    let r: [u32; 16] = std::mem::transmute(_mm512_permutexvar_epi32(v(a), v(b)));
    bad += u32::from(r != std::array::from_fn(|i| b[a[i] as usize % 16]));
    let (q, w): ([u64; 8], [u64; 8]) = (std::mem::transmute(a), std::mem::transmute(b));
    let r: [u64; 8] = std::mem::transmute(_mm512_permutexvar_epi64(v(a), v(b)));
    bad += u32::from(r != std::array::from_fn(|i| w[q[i] as usize % 8]));
    let (x, y) = (bytes(a), bytes(b));
    let r: [u8; 64] = std::mem::transmute(_mm512_shuffle_epi8(v(a), v(b)));
    bad += u32::from(r != std::array::from_fn(|i| if y[i] & 0x80 != 0 { 0 } else { x[i / 16 * 16 + (y[i] & 15) as usize] }));
    bad
}
fn main() {
    let has = is_x86_feature_detected!("avx512f") && is_x86_feature_detected!("avx512bw");
    let (mut s, mut bad) = (7u64, 0);
    for _ in 0..200 {
        let mut one = || std::array::from_fn(|_| next(&mut s));
        let (a, b, c) = (one(), one(), one());
        if has { bad += unsafe { check(a, b, c) }; }
    }
    println!("{bad} wrong");
}
