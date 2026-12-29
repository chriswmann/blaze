//! C-variadic functions defined in Rust (`mut args: ...`), whose `VaList` under System V x86-64
//! is a register save area, two offsets into it and the caller's stacked arguments (AMD64 psABI
//! 3.5.7): each class of argument past its registers, 128-bit integers, named arguments on the
//! stack, a copied list, a list handed to another function, and one handed to glibc, where C's
//! `va_list` parameter is its address.

#![feature(c_variadic_int128)]

use std::ffi::{CStr, VaList, c_char, c_int};
use std::hint::black_box;

unsafe extern "C" {
    fn vsnprintf(to: *mut c_char, size: usize, format: *const c_char, args: VaList<'_>) -> c_int;
}

/// One letter an argument: `i` an `i32`, `l` an `i64`, `d` an `f64`, `s` a C string.
#[inline(never)]
unsafe extern "C" fn listed(kinds: *const c_char, mut args: ...) -> usize {
    let kinds = unsafe { CStr::from_ptr(kinds) }.to_str().unwrap();
    let mut out = String::new();
    for kind in kinds.chars() {
        let one = unsafe {
            match kind {
                'i' => format!("{}", args.next_arg::<i32>()),
                'l' => format!("{}", args.next_arg::<i64>()),
                'd' => format!("{:?}", args.next_arg::<f64>()),
                _ => format!("{:?}", CStr::from_ptr(args.next_arg::<*const c_char>()).to_str().unwrap()),
            }
        };
        out.push_str(&one);
        out.push(' ');
    }
    println!("{kinds}: {out}");
    kinds.len()
}

/// Its named arguments fill the registers and two eightbytes of the stack.
#[inline(never)]
unsafe extern "C" fn named_past_registers(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, x: f64, h: u64, mut args: ...) -> u64 {
    let sum = a + b + c + d + e + f + g + h + x as u64;
    let (p, q, r) = unsafe { (args.next_arg::<u64>(), args.next_arg::<f64>(), args.next_arg::<u64>()) };
    sum * 1_000_000 + p * 10_000 + (q * 10.0) as u64 * 100 + r
}

/// A 128-bit integer takes two general registers or none: with one left it is on the stack, at
/// 16, and the next word takes the register.
#[inline(never)]
unsafe extern "C" fn wides(_: u64, mut args: ...) -> (u128, u128, u64, u128, u64) {
    unsafe {
        let first = args.next_arg::<u128>();
        let _ = args.next_arg::<u64>();
        (first, args.next_arg::<u128>(), args.next_arg::<u64>(), args.next_arg::<u128>(), args.next_arg::<u64>())
    }
}

fn rest(mut args: VaList<'_>, n: usize) -> i64 {
    (0..n).map(|_| unsafe { args.next_arg::<i64>() }).sum()
}

/// The first argument, then the sum of the rest twice: by a copy and by the list itself.
#[inline(never)]
unsafe extern "C" fn copied(n: usize, mut args: ...) -> [i64; 3] {
    let first = unsafe { args.next_arg::<i64>() };
    let again = args.clone();
    [first, rest(again, n - 1), rest(args, n - 1)]
}

#[inline(never)]
unsafe extern "C" fn formatted(to: *mut c_char, size: usize, format: *const c_char, args: ...) -> c_int {
    unsafe { vsnprintf(to, size, format, args) }
}

fn main() {
    unsafe {
        listed(c"".as_ptr());
        listed(c"ids".as_ptr(), -7i32, 2.5f64, c"three".as_ptr());
        // Past the five general registers left, then past the eight vector ones, interleaved.
        listed(c"lllllll".as_ptr(), 1i64, 2i64, 3i64, 4i64, 5i64, 6i64, i64::MIN);
        listed(c"dddddddddd".as_ptr(), 0.0f64, 1.0f64, 2.0f64, 3.0f64, 4.0f64, 5.0f64, 6.0f64, 7.0f64, 8.5f64, -9.0f64);
        listed(
            c"idididididididididii".as_ptr(),
            1i32, 1.5f64, 2i32, 2.5f64, 3i32, 3.5f64, 4i32, 4.5f64, 5i32, 5.5f64, 6i32, 6.5f64, 7i32, 7.5f64, 8i32, 8.5f64, 9i32, 9.5f64, 10i32, -11i32,
        );
        let through: unsafe extern "C" fn(*const c_char, ...) -> usize = black_box(listed);
        println!("through a pointer {}", through(c"sl".as_ptr(), c"x".as_ptr(), 1i64 << 40));

        println!("named {}", named_past_registers(1, 2, 3, 4, 5, 6, 7, 9.0, 8, 12u64, 3.4f64, 56u64));
        println!("copied {:?} {:?}", copied(3, 5i64, 6i64, 7i64), copied(8, 1i64, 2i64, 3i64, 4i64, 5i64, 6i64, 7i64, 8i64));

        let wide = (7u128 << 100) + 9;
        println!("wides {:?}", wides(0, wide, 1u64, wide + 1, 2u64, wide + 2, 3u64));

        let mut to = [0; 128];
        let wrote = formatted(
            to.as_mut_ptr(), to.len(), c"%d|%s|%.2f|%ld|%x|%c|%.1f".as_ptr(),
            42i32, c"text".as_ptr(), 6.25f64, -5i64, 255u32, b'z' as i32, 1.5f64,
        );
        println!("formatted {wrote} {:?}", CStr::from_ptr(to.as_ptr()).to_str().unwrap());
    }
}
