//! An `impl Trait` in a generic parameter's own bound is an anonymous type parameter, as one in
//! a parameter's type is: polars' `CloudOptions::with_aws` takes
//! `I: IntoIterator<Item = (Key, impl Into<String>)>`.
use std::fmt::{Debug, Display};

#[derive(Debug, Default)]
struct Options<T> {
    rows: Vec<(T, String)>,
}

impl<T: Copy> Options<T> {
    fn with<I: IntoIterator<Item = (T, impl Into<String>)>>(mut self, rows: I) -> Self {
        self.rows.extend(rows.into_iter().map(|(key, value)| (key, value.into())));
        self
    }
}

fn pairs<A, I: IntoIterator<Item = (impl AsRef<str>, impl Into<u64>)>>(rows: I, one: A, last: impl Display) -> String
where
    A: Debug,
{
    let mut text = format!("{one:?}");
    for (name, value) in rows {
        text += &format!(" {}={}", name.as_ref(), value.into());
    }
    format!("{text} {last}")
}

fn nested<F: Fn(u8) -> R, R: IntoIterator<Item = impl IntoIterator<Item = impl Into<i64>>>>(make: F) -> i64 {
    let mut sum = 0;
    for row in make(3) {
        for one in row {
            sum += one.into();
        }
    }
    sum
}

fn main() {
    let options = Options::default().with(vec![(1u8, "a"), (2, "b")]).with([(3, 'c')]).with(Some((4, String::from("d"))));
    println!("{options:?}");
    println!("{}", pairs([("x", 1u8), ("y", 2)], [0; 2], 'z'));
    println!("{}", pairs(vec![(String::from("w"), 7u32)], (), 1.5));
    println!("{}", nested(|n| vec![vec![i32::from(n); 2], vec![4]]));
}
