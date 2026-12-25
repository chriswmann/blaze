//! Casts between floats and 128-bit integers: truncated, saturated at the ends, 0 for a NaN; and
//! rounded to nearest, ties to even, the other way. `expected.txt` is from exact arithmetic.
use std::hint::black_box as bb;
macro_rules! t { ($($x:expr),*) => { $( {
    let d: f64 = $x; let f = d as f32;
    println!("{d:e} u128={} i128={} | f32 u128={} i128={}", bb(d) as u128, bb(d) as i128, bb(f) as u128, bb(f) as i128);
} )* } }
macro_rules! k { ($($x:expr),*) => { $( { println!("const {} {}", $x as u128, $x as i128); } )* } }
macro_rules! b { ($($x:expr),*) => { $( { let u: u128 = $x; let i = u as i128; println!("{u} f64={:x} f32={:x} | {i} f64={:x} f32={:x}", (bb(u) as f64).to_bits(), (bb(u) as f32).to_bits(), (bb(i) as f64).to_bits(), (bb(i) as f32).to_bits()); } )* } }
fn main() {
    t!(0.0, -0.0, 0.5, -0.5, 1.0, -1.0, 1.5e19, 1.8446744073709552e19, 3.6893488147419103e19, -3.6893488147419103e19, 1e30, -1e30, 1.7014118346046923e38, -1.7014118346046923e38, 3.4e38, 3.402823669209385e38, f64::MAX, f64::MIN, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, f64::MIN_POSITIVE);
    k!(f64::MAX, f64::MIN, f64::NAN, f32::MAX, 1e30f64, -1e30f64);
    println!("{}", u32::MAX as u128 <= f64::MAX as u128);
    b!(0, 1, u64::MAX as u128, 1 << 64, (1 << 64) + 1, u128::MAX, 1 << 127, (1 << 127) - 1, 0x1234_5678_9abc_def0_1122_3344_5566_7788, (1u128 << 53) + 1, (1u128 << 100) + (1 << 47), (1u128 << 100) + (1 << 47) + 1);
}
