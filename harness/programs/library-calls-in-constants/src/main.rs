// Stable `const fn`s of the library whose bodies are intrinsics, called in constants. Each line
// prints the constant beside the same call at run time.
use std::hint::black_box;
use std::mem::{align_of_val, size_of_val};
use std::num::NonZeroU32;

const DIV: [Option<i32>; 4] = [7i32.checked_div(-2), 7i32.checked_div(0), i32::MIN.checked_div(-1), (-7i32).checked_rem(3)];
const NONZERO: u32 = match NonZeroU32::new(6) {
    Some(by) => 45 / by.get() + 45u32.div_ceil(by.get()),
    None => 0,
};
const SIGNS: [i64; 3] = [(-9i64).signum(), 0i64.signum(), 12i64.signum()];
const WRITTEN: [u16; 3] = {
    let mut to = [1u16, 2, 3];
    let at = &raw mut to as *mut u16;
    unsafe {
        at.wrapping_add(2).write(9);
        at.wrapping_add(3).wrapping_sub(3).write(8);
        std::ptr::write(at.add(1), 7);
    }
    to
};
const TEXT: &str = "héllo";
const SIZES: [usize; 5] = [size_of_val(&5u16), size_of_val(TEXT), size_of_val::<[u32]>(&[1, 2, 3]), align_of_val::<[u32]>(&[1]), size_of_val::<[u64]>(&[])];
const REPLACED: (String, u8) = {
    let mut s = String::new();
    std::mem::forget(std::mem::replace(&mut s, String::new()));
    (s, 4)
};

fn main() {
    let seven = black_box(7i32);
    println!("{DIV:?} {:?}", [seven.checked_div(-2), seven.checked_div(0), black_box(i32::MIN).checked_div(-1), (-seven).checked_rem(3)]);
    println!("{NONZERO} {}", black_box(45u32) / 6 + black_box(45u32).div_ceil(6));
    println!("{SIGNS:?} {:?}", black_box([-9i64, 0, 12]).map(i64::signum));
    println!("{WRITTEN:?}");
    println!("{SIZES:?} {:?}", [size_of_val(black_box(&5u16)), size_of_val(black_box(TEXT)), size_of_val(black_box(&[1u32, 2, 3][..])), 4, 0]);
    println!("{REPLACED:?}");
}
