//! A struct with no `Drop` of its own that holds one by value: dropping the struct runs the
//! field's `Drop`, which needs the type behind its pointer (its size, and its own drop). A
//! generic fn that only drops such a struct may not be shared between those types.
use std::rc::{Rc, Weak};
use std::sync::Arc;

struct Noisy(&'static str);
impl Drop for Noisy {
    fn drop(&mut self) {
        println!("drop {}", self.0);
    }
}

struct Shared<T> {
    held: Arc<T>,
}
struct Nested<T> {
    inner: Shared<T>,
}
struct Seen<T: ?Sized> {
    weak: Weak<T>,
}

#[inline(never)]
fn finish<T>(_value: Shared<T>) {}
#[inline(never)]
fn finish_nested<T>(_value: Nested<T>) {}
#[inline(never)]
fn forget_seen<T>(_value: Seen<T>) {}

fn main() {
    finish(Shared { held: Arc::new(Noisy("one")) });
    finish(Shared { held: Arc::new([7u8; 3]) });
    finish(Shared { held: Arc::new(String::from("a string long enough to be on the heap")) });
    finish_nested(Nested { inner: Shared { held: Arc::new(vec![Noisy("two"), Noisy("three")]) } });
    finish_nested(Nested { inner: Shared { held: Arc::new(9u64) } });
    let value = Rc::new([1u64; 100]);
    let seen = Seen { weak: Rc::downgrade(&value) };
    drop(value);
    forget_seen(seen);
    let value = Rc::new(Noisy("four"));
    forget_seen(Seen { weak: Rc::downgrade(&value) });
    println!("end");
}
