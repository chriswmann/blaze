//! An intrinsic's immediate argument is a constant read where the call stands: in a block, through
//! the block's own glob import.

#[cfg(target_arch = "x86_64")]
mod simd {
    #[inline]
    const fn _mm_shuffle(z: u32, y: u32, x: u32, w: u32) -> i32 { ((z << 6) | (y << 4) | (x << 2) | w) as i32 }
    pub fn acc(a: &mut [u64; 2]) {
        unsafe {
            #[cfg(target_arch = "x86")]
            use core::arch::x86::*;
            #[cfg(target_arch = "x86_64")]
            use core::arch::x86_64::*;
            let p = a.as_mut_ptr() as *mut __m128i;
            for _ in 0..1 { let d = _mm_loadu_si128(p); let lo = _mm_shuffle_epi32(d, _mm_shuffle(0, 3, 0, 1)); _mm_storeu_si128(p, _mm_mul_epu32(d, lo)); }
        }
    }
    pub unsafe fn prefetch_l2_impl(ptr: *const u8) {
        #[cfg(target_arch = "x86_64")]
        { use std::arch::x86_64::*; unsafe { _mm_prefetch(ptr as *const _, _MM_HINT_T1) }; }
    }
}
fn main() {
    let mut a = [3u64 << 32 | 5, 7];
    #[cfg(target_arch = "x86_64")]
    {
        simd::acc(&mut a);
        unsafe { simd::prefetch_l2_impl(a.as_ptr() as _) };
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        a = [(a[0] & 0xffff_ffff) * (a[0] >> 32), 0];
    }
    println!("{a:?}");
}
