//! A `static` declared in a block is one place in memory, whether the function around it, a
//! method of an impl in the block, a nested function or a closure names it.
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

fn place<T>(of: &'static T) -> usize {
    of as *const T as usize
}

fn drops() {
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    struct Empty;
    impl Drop for Empty {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Ordering::Relaxed);
        }
    }
    drop(Empty);
    drop([const { Empty }; 3]);
    println!("drops {}", DROPS.load(Ordering::Relaxed));
}

fn declared_after() {
    struct Counter;
    impl Counter {
        fn place(&self) -> usize {
            place(&COUNT)
        }
        fn bump() -> usize {
            COUNT.fetch_add(1, Ordering::Relaxed)
        }
    }
    Counter::bump();
    let by_closure = || place(&COUNT);
    println!("declared after {} {} {}", Counter::bump(), Counter.place() == place(&COUNT), by_closure() == place(&COUNT));
    static COUNT: AtomicUsize = AtomicUsize::new(5);
}

/// Each block's own `static` of one name and one text.
fn two_of_one_name() {
    trait Place {
        fn place() -> usize;
    }
    let outer = {
        static N: AtomicUsize = AtomicUsize::new(1);
        struct Outer;
        impl Place for Outer {
            fn place() -> usize {
                N.fetch_add(1, Ordering::Relaxed);
                place(&N)
            }
        }
        let inner = {
            static N: AtomicUsize = AtomicUsize::new(1);
            struct Inner;
            impl Place for Inner {
                fn place() -> usize {
                    place(&N)
                }
            }
            (Inner::place(), place(&N), N.load(Ordering::Relaxed))
        };
        (Outer::place(), place(&N), N.load(Ordering::Relaxed), inner)
    };
    let (method, own, count, (in_method, in_own, in_count)) = outer;
    println!("two of one name {} {} {} {count} {in_count}", method == own, in_method == in_own, own != in_own);
}

/// A nested function's own `static`, the function called by the block and by a method.
fn in_a_nested_function() {
    fn next() -> usize {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        struct Step;
        impl Step {
            fn take() -> usize {
                NEXT.fetch_add(1, Ordering::Relaxed)
            }
        }
        Step::take();
        NEXT.fetch_add(1, Ordering::Relaxed)
    }
    struct Caller;
    impl Caller {
        fn call() -> usize {
            next()
        }
    }
    println!("in a nested function {} {} {}", next(), Caller::call(), next());
}

macro_rules! counted {
    ($name:ident, $body:expr) => {{
        static $name: AtomicUsize = AtomicUsize::new(0);
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                $name.fetch_add(1, Ordering::Relaxed);
            }
        }
        let guard = Guard;
        $body;
        drop(guard);
        $name.load(Ordering::Relaxed)
    }};
}

fn thread_locals() {
    thread_local! {
        static SEEN: Cell<u32> = const { Cell::new(0) };
    }
    static mut WRITTEN: u32 = 0;
    struct Seen;
    impl Seen {
        fn see(self) {
            SEEN.set(SEEN.get() + 1);
            // SAFETY: only this thread writes or reads it.
            unsafe { WRITTEN += 2 }
        }
    }
    Seen.see();
    Seen.see();
    // SAFETY: as above.
    println!("thread local {} {}", SEEN.get(), unsafe { WRITTEN });
}

fn main() {
    drops();
    declared_after();
    two_of_one_name();
    in_a_nested_function();
    println!("by a macro {} {}", counted!(A, ()), counted!(B, ()));
    thread_locals();
}
