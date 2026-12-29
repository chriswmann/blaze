//! Constants of aggregate types as patterns, matched while a constant is evaluated and again at
//! run time: the two must agree. libm's hexadecimal float parser does this (`Ok((bits, Status::OK))`).
use std::hint::black_box;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Status(u8);

impl Status {
    const OK: Status = Status(0);
    const INEXACT: Status = Status(4);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Circle(u32),
    Rect { wide: u32, state: Status },
    Empty,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Padded {
    small: u8,
    large: u32,
}

const RECT: Shape = Shape::Rect { wide: 3, state: Status::INEXACT };
const WORDS: [u16; 3] = [1, 2, 600];
const PADDED: Padded = Padded { small: 1, large: 70_000 };
const NAMES: &[&str] = &["one", "two"];
const NAMED: Option<&str> = Some("");
const MAYBE: Option<&Status> = Some(&Status::INEXACT);

const fn parsed(value: Result<(u32, Status), ()>) -> u32 {
    match value {
        Ok((bits, Status::OK)) => bits,
        Ok((bits, Status::INEXACT)) => bits + 1000,
        Ok(_) => 1,
        Err(()) => 2,
    }
}

const fn shape(value: Shape) -> u32 {
    match value {
        RECT => 1,
        Shape::Circle(n) => n,
        Shape::Rect { wide, .. } => wide * 10,
        Shape::Empty => 4,
    }
}

const fn words(value: [u16; 3]) -> u32 {
    match value {
        WORDS => 1,
        _ => 2,
    }
}

const fn padded(value: Padded) -> u32 {
    match value {
        PADDED => 1,
        _ => 2,
    }
}

const fn names(value: &[&str]) -> u32 {
    match value {
        NAMES => 1,
        _ => 2,
    }
}

const fn maybe(value: Option<&Status>) -> u32 {
    match value {
        MAYBE => 1,
        Some(_) => 2,
        None => 3,
    }
}

const fn named(value: Option<&str>) -> u32 {
    match value {
        NAMED => 1,
        Some(_) => 2,
        None => 3,
    }
}

macro_rules! both {
    ($($call:ident($($value:expr),+ $(,)?);)+) => {$(
        let fixed = [$(const { $call($value) }),+];
        let run = [$($call(black_box($value))),+];
        println!("{} {fixed:?} {}", stringify!($call), fixed == run);
    )+};
}

fn main() {
    both! {
        parsed(Ok((7, Status(0))), Ok((7, Status(4))), Ok((7, Status(5))), Err(()));
        shape(Shape::Rect { wide: 3, state: Status(4) }, Shape::Rect { wide: 3, state: Status(0) }, Shape::Circle(3), Shape::Empty);
        words([1, 2, 600], [1, 2, 601]);
        padded(Padded { small: 1, large: 70_000 }, Padded { small: 2, large: 70_000 });
        names(&["one", "two"], &["one", "too"], &["one"]);
        maybe(Some(&Status(4)), Some(&Status(1)), None);
        named(Some(""), Some("a"), None);
    }
}
