//! A fragment a `macro_rules!` macro passes on is one operand to the parser and only its own
//! tokens to a macro: no parentheses the program did not write.

macro_rules! text {
    ($e:expr) => { concat!(stringify!($e), " / ", stringify!(a $e b)) };
}
macro_rules! text_again {
    ($e:expr) => { text!($e) };
}
macro_rules! trees {
    ($($t:tt)*) => { concat!($(stringify!($t), ";"),*) };
}
macro_rules! expr_as_trees {
    ($e:expr) => { trees!($e x) };
}
macro_rules! ty {
    ($t:ty) => { concat!(stringify!($t), " / ", stringify!(&$t), " / ", stringify!($t < 1)) };
}
macro_rules! pat {
    ($p:pat) => { stringify!($p) };
}
macro_rules! seen_expr {
    ($e:expr) => { seen::seen!($e) };
}
macro_rules! seen_ty {
    ($t:ty) => { seen::seen!($t) };
}
macro_rules! seen_pat {
    ($p:pat) => { seen::seen!($p) };
}
macro_rules! in_an_item {
    ($name:ident, $e:expr, $t:ty) => {
        fn $name() -> (&'static str, &'static str, i32) {
            (stringify!($e), seen::seen!($e, $t), 2 * $e)
        }
    };
}
macro_rules! derived {
    ($t:ty, $e:expr) => {
        #[derive(seen::Seen)]
        #[allow(dead_code)]
        struct Of([&'static $t; $e]);
    };
}
macro_rules! doubled {
    ($t:tt) => { 2 * $t };
}
macro_rules! as_a_tree {
    ($e:expr) => { doubled!($e) };
}
macro_rules! less {
    ($e:expr, $t:ty) => { $e as $t < 300 };
}

macro_rules! in_a_nested_item {
    ($e:expr) => { in_an_item!(nested, 5 - $e, dyn Fn() + Send); };
}

in_an_item!(item, 1 + 2, dyn Fn() + Send);
in_a_nested_item!(1 + 2);
derived!(dyn Fn() + Send, 1 + 2);

fn main() {
    println!("{}", text!(1 + 2));
    println!("{}", text!((1 + 2)));
    println!("{}", text_again!(1 + 2));
    println!("{}", text_again!(::std::io::Read));
    println!("{}", text!(-1));
    println!("{}", expr_as_trees!(1 + 2));
    println!("{}", expr_as_trees!((1 + 2)));
    println!("{}", ty!(dyn Fn() + Send));
    println!("{}", pat!(Some(1) | None));
    println!("{}", seen_expr!(1 + 2));
    println!("{}", seen_expr!((1 + 2)));
    println!("{}", seen_expr!(::std::io::Read));
    println!("{}", seen_ty!(dyn Fn() + Send));
    println!("{}", seen_pat!(Some(1) | None));
    println!("{:?}", item());
    println!("{:?}", nested());
    println!("{DERIVED}");
    println!("{} {}", as_a_tree!(1 + 2), less!(299 + 1, u16));
}
