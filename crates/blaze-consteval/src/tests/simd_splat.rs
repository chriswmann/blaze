//! `simd_splat` in a constant: core's `Simd::splat` and `Simd::ZERO`, which `_mm_movemask_epi8`
//! and memchr's SSE2 search read. The pinned core: "Creates a vector where every lane has the
//! provided value." The result's bytes are its lanes in order, each the value.
//!
//! Control: with the arm taken out of machine.rs `intrinsic` (it falls to `other =>
//! unsupported(..)`), the constant is refused "simd_splat is not evaluated yet".

use super::world;
use crate::Intrinsic;

/// Prints `test tests::simd_splat::every_lane_is_the_value ... ok`.
#[test]
fn every_lane_is_the_value() {
    let mut w = world();
    let (p0, p1) = (w.fx.param(0), w.fx.param(1));
    w.intrinsic("simd_splat", 2, &[p1], p0, Intrinsic::Simd(blaze_build::intrinsics::simd::SimdOp::Splat));
    w.konst("S", "[u16; 4]", "simd_splat::<[u16; 4], u16>(0x0102)");
    w.konst("Z", "[u8; 16]", "simd_splat::<[u8; 16], u8>(0)");
    w.build();
    let s = w.eval("S").unwrap_or_else(|e| panic!("`S`: {:?}", e.refusal));
    bstd::test::assert_eq!(s.data.allocs[0].bytes.as_slice(), &[2, 1, 2, 1, 2, 1, 2, 1], "four lanes of 0x0102, little-endian");
    let z = w.eval("Z").unwrap_or_else(|e| panic!("`Z`: {:?}", e.refusal));
    bstd::test::assert_eq!(z.data.allocs[0].bytes.as_slice(), &[0; 16]);
}
