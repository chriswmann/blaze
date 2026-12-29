//! `#[unsafe(naked)]` functions and the x86-64 `asm!` forms the launcher's resolver, its
//! thread-local root and blaze-sys's `vfork` are written in: a `naked_asm!` block that saves
//! every argument register around a call of a `sym` operand, numeric labels, an address of a
//! base, an index and a displacement, `fs:[0]`, and exchanges with memory. A launcher built by
//! blaze stopped at the first of them.

use std::arch::{asm, naked_asm};
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};

static CALLS: AtomicU64 = AtomicU64::new(0);

/// Writes every register a call may, so a trampoline that kept too few is seen.
#[inline(never)]
extern "C" fn note(word: u64) -> u64 {
    CALLS.fetch_add(word, Ordering::Relaxed);
    unsafe {
        asm!(
            "mov rsi, -1", "mov rdx, -1", "mov rcx, -1", "mov r8, -1", "mov r9, -1",
            "movq xmm0, rsi", "movdqa xmm1, xmm0", "movups xmm7, xmm0",
            out("rsi") _, out("rdx") _, out("rcx") _, out("r8") _, out("r9") _,
            out("xmm0") _, out("xmm1") _, out("xmm7") _,
        );
    }
    word * 2
}

extern "C" fn target(a: u64, b: f64, c: u64, d: u64, e: u64, f: u64, g: u64, h: f64, on_stack: u64) -> f64 {
    (a + 10 * c + 100 * d + 1_000 * e + 10_000 * f + 100_000 * g + 1_000_000 * on_stack) as f64 + b * h
}

/// Calls `note(5)`, then jumps to `target` with the arguments it was given.
#[unsafe(naked)]
extern "C" fn trampoline(a: u64, b: f64, c: u64, d: u64, e: u64, f: u64, g: u64, h: f64, on_stack: u64) -> f64 {
    naked_asm!(
        "push rdi", "push rsi", "push rdx", "push rcx", "push r8", "push r9",
        "sub rsp, 40",
        "movups xmmword ptr [rsp], xmm0",
        "movups xmmword ptr [rsp + 16], xmm1",
        "mov edi, {word}",
        "call {note}",
        "movups xmm1, xmmword ptr [rsp + 16]",
        "movups xmm0, xmmword ptr [rsp]",
        "add rsp, 40",
        "pop r9", "pop r8", "pop rcx", "pop rdx", "pop rsi", "pop rdi",
        "lea r11, [rip + {target}]",
        "jmp r11",
        word = const 5,
        note = sym note,
        target = sym target,
    )
}

/// The sum of `n` words from `at`.
#[unsafe(naked)]
unsafe extern "C" fn sum(at: *const u64, n: usize) -> u64 {
    naked_asm!(
        "xor eax, eax",
        "test rsi, rsi",
        "jz 3f",
        "xor ecx, ecx",
        "2:",
        "add rax, qword ptr [rdi + rcx*8]",
        "inc rcx",
        "cmp rcx, rsi",
        "jb 2b",
        "3: ret",
    )
}

/// The address `%fs` is based at, by the word there, which on Linux is its own address.
fn thread_pointer() -> u64 {
    let word: u64;
    unsafe { asm!("mov {}, qword ptr fs:[0]", out(reg) word, options(nostack, preserves_flags, readonly)) };
    word
}

fn main() {
    let through: extern "C" fn(u64, f64, u64, u64, u64, u64, u64, f64, u64) -> f64 = black_box(trampoline);
    println!("trampoline {} calls {}", through(1, 0.5, 2, 3, 4, 5, 6, 3.0, 7), CALLS.load(Ordering::Relaxed));

    let words = [3u64, 5, 7, 11, 13];
    println!("sums {} {} {}", unsafe { sum(words.as_ptr(), 5) }, unsafe { sum(words.as_ptr(), 1) }, unsafe { sum(words.as_ptr(), 0) });

    let here = thread_pointer();
    let there = std::thread::spawn(thread_pointer).join().unwrap();
    println!("thread pointers: aligned {}, their own {}, distinct {}", here % 16 == 0, here == thread_pointer(), here != there);

    let mut cell = 40u64;
    let (mut old, seen): (u64, u64);
    unsafe {
        old = 2;
        asm!(
            "lock xadd qword ptr [{at}], {old}",
            "mov rax, 42",
            "lock cmpxchg qword ptr [{at}], {new}",
            at = in(reg) &raw mut cell, old = inout(reg) old, new = in(reg) 77u64, out("rax") seen,
        );
    }
    println!("exchanges {old} {seen} {cell}");

    let called: u64;
    unsafe { asm!("call {f}", f = sym note, inout("rdi") 9u64 => _, out("rax") called, clobber_abi("C")) };
    println!("called {called} calls {}", CALLS.load(Ordering::Relaxed));
}
