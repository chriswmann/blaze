// Data built in the constant evaluator's heap and kept in the program, as blaze-text keeps each
// struct's field names for `{:?}`.
#![feature(core_intrinsics, const_heap)]
#![allow(internal_features)]

use std::intrinsics::{const_allocate, const_deallocate, const_make_global};

struct Row {
    name: &'static str,
    values: &'static [u32],
}

const fn squares(count: usize) -> &'static [u32] {
    if count == 0 {
        // Promoted: it outlives the loop below, a statement, that keeps it in a block.
        return &[];
    }
    unsafe {
        let at = const_allocate(4 * count, 4) as *mut u32;
        let mut i = 0;
        while i < count {
            at.add(i).write((i * i) as u32);
            i += 1;
        }
        std::slice::from_raw_parts(const_make_global(at as *mut u8) as *const u32, count)
    }
}

const fn rows<const N: usize>(names: [&'static str; N]) -> &'static [Row] {
    unsafe {
        let at = const_allocate(size_of::<Row>() * N, align_of::<Row>()) as *mut Row;
        let mut i = 0;
        while i < N {
            at.add(i).write(Row { name: names[i], values: squares(i) });
            i += 1;
        }
        std::slice::from_raw_parts(const_make_global(at as *mut u8) as *const Row, N)
    }
}

const SUM: u32 = unsafe {
    let at = const_allocate(8, 4) as *mut u32;
    at.write(40);
    at.add(1).write(2);
    let sum = at.read() + at.add(1).read();
    const_deallocate(at as *mut u8, 8, 4);
    sum
};

static TABLE: &[Row] = rows(["none", "one", "two", "three"]);

fn main() {
    for row in TABLE {
        println!("{} {:?}", row.name, row.values);
    }
    println!("{SUM}");
    // At run time there is no such heap: null, a no-op, the pointer itself.
    let mut x = 5u8;
    unsafe {
        println!("{}", const_allocate(8, 8).is_null());
        const_deallocate(&mut x, 1, 1);
        println!("{}", *const_make_global(&mut x));
    }
}
