"""Writes src/main.rs: AVX-512 permutes and ternary logic against their definitions (Intel SDM)."""
TABLES = [0x00, 0x01, 0x1E, 0x69, 0x80, 0x96, 0xCA, 0xE8, 0xFE, 0xFF, 0x3C, 0x5A]
calls = "\n".join(
    f"    let r: [u32; 16] = std::mem::transmute(_mm512_ternarylogic_epi32::<{t}>(v(a), v(b), v(c)));\n"
    f"    bad += u32::from(r != ternary({t}, a, b, c));"
    for t in TABLES)
print(f"""// Written by generate.py. On a machine without the features only the definitions run.
use std::arch::x86_64::*;
fn v(x: [u32; 16]) -> __m512i {{ unsafe {{ std::mem::transmute(x) }} }}
fn next(s: &mut u64) -> u32 {{ *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (*s >> 32) as u32 }}
fn ternary(t: u32, a: [u32; 16], b: [u32; 16], c: [u32; 16]) -> [u32; 16] {{
    let mut out = [0u32; 16];
    for i in 0..16 {{ for k in 0..32 {{
        let at = (a[i] >> k & 1) << 2 | (b[i] >> k & 1) << 1 | (c[i] >> k & 1);
        out[i] |= (t >> at & 1) << k;
    }} }}
    out
}}
fn bytes(x: [u32; 16]) -> [u8; 64] {{ unsafe {{ std::mem::transmute(x) }} }}
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn check(a: [u32; 16], b: [u32; 16], c: [u32; 16]) -> u32 {{
    let mut bad = 0;
{calls}
    let r: [u32; 16] = std::mem::transmute(_mm512_permutexvar_epi32(v(a), v(b)));
    bad += u32::from(r != std::array::from_fn(|i| b[a[i] as usize % 16]));
    let (q, w): ([u64; 8], [u64; 8]) = (std::mem::transmute(a), std::mem::transmute(b));
    let r: [u64; 8] = std::mem::transmute(_mm512_permutexvar_epi64(v(a), v(b)));
    bad += u32::from(r != std::array::from_fn(|i| w[q[i] as usize % 8]));
    let (x, y) = (bytes(a), bytes(b));
    let r: [u8; 64] = std::mem::transmute(_mm512_shuffle_epi8(v(a), v(b)));
    bad += u32::from(r != std::array::from_fn(|i| if y[i] & 0x80 != 0 {{ 0 }} else {{ x[i / 16 * 16 + (y[i] & 15) as usize] }}));
    bad
}}
fn main() {{
    let has = is_x86_feature_detected!("avx512f") && is_x86_feature_detected!("avx512bw");
    let (mut s, mut bad) = (7u64, 0);
    for _ in 0..200 {{
        let mut one = || std::array::from_fn(|_| next(&mut s));
        let (a, b, c) = (one(), one(), one());
        if has {{ bad += unsafe {{ check(a, b, c) }}; }}
    }}
    println!("{{bad}} wrong");
}}""")
