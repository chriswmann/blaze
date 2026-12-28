//! 16-byte `repr(simd)` vectors in `extern "C"` signatures: one SSE register each, the ninth on
//! the stack, 16-aligned (AMD64 psABI 3.2.3). Four of wasmtime's functions were unbuilt for them.
//! glibc's libmvec, built by another compiler, is called with them too.

use std::arch::x86_64::*;
use std::ffi::{c_char, c_int, c_void};
use std::hint::black_box;

unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(of: *mut c_void, name: *const c_char) -> *mut c_void;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Wrapped(__m128i);

fn floats(v: __m128) -> [f32; 4] {
    unsafe { std::mem::transmute(v) }
}

#[inline(never)]
extern "C" fn scaled(tag: u32, x: __m128, by: f32, y: __m128) -> __m128 {
    unsafe { _mm_add_ps(_mm_mul_ps(x, _mm_set1_ps(by)), _mm_add_ps(y, _mm_set1_ps(tag as f32))) }
}

#[inline(never)]
extern "C" fn doubles(x: __m128d, y: __m128d) -> __m128d {
    unsafe { _mm_sub_pd(x, y) }
}

#[inline(never)]
extern "C" fn wrapped(x: Wrapped, y: __m128i) -> Wrapped {
    Wrapped(unsafe { _mm_xor_si128(x.0, y) })
}

/// Eight in registers, then the ninth and tenth on the stack with a word between them.
#[inline(never)]
extern "C" fn many(
    a: __m128i, b: __m128i, c: __m128i, d: __m128i, e: __m128i, f: __m128i, g: __m128i, h: __m128i,
    i: __m128i, w: [f64; 1], j: __m128i,
) -> __m128i {
    let mut sum = unsafe { _mm_set1_epi32(w[0] as i32) };
    for (k, v) in [a, b, c, d, e, f, g, h, i, j].into_iter().enumerate() {
        let k = unsafe { _mm_set1_epi32(k as i32 + 1) };
        let v: [i32; 4] = unsafe { std::mem::transmute(v) };
        let k: [i32; 4] = unsafe { std::mem::transmute(k) };
        let part = [v[0] * k[0], v[1] * k[1], v[2] * k[2], v[3] * k[3]];
        sum = unsafe { _mm_add_epi32(sum, std::mem::transmute(part)) };
    }
    sum
}

fn ints(v: __m128i) -> [i32; 4] {
    unsafe { std::mem::transmute(v) }
}

fn main() {
    unsafe {
        let x = _mm_setr_ps(1.0, 2.0, 3.0, 4.0);
        let y = _mm_setr_ps(0.5, 0.25, 0.0, -0.5);
        println!("{:?}", floats(scaled(black_box(7), x, 10.0, y)));
        let through: extern "C" fn(u32, __m128, f32, __m128) -> __m128 = black_box(scaled);
        println!("{:?}", floats(through(1, y, 2.0, x)));
        let d: [f64; 2] = std::mem::transmute(doubles(_mm_setr_pd(5.5, -1.0), _mm_setr_pd(0.5, 1.0)));
        println!("{d:?}");
        println!("{:?}", ints(wrapped(Wrapped(_mm_setr_epi32(1, 2, 3, 4)), _mm_set1_epi32(8)).0));
        let v = |k: i32| _mm_setr_epi32(k, 10 * k, 100 * k, -k);
        println!("{:?}", ints(many(v(1), v(2), v(3), v(4), v(5), v(6), v(7), v(8), v(9), [1000.0], v(10))));

        let mvec = dlopen(c"libmvec.so.1".as_ptr(), 2);
        assert!(!mvec.is_null(), "glibc's libmvec.so.1 is not on this machine");
        let powf = dlsym(mvec, c"_ZGVbN4vv_powf".as_ptr());
        assert!(!powf.is_null());
        let powf: extern "C" fn(__m128, __m128) -> __m128 = std::mem::transmute(powf);
        println!("{:?}", floats(powf(x, _mm_set1_ps(2.0))).map(f32::round));
    }
}
