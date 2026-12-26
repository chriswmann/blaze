//! `for<'a> Fn(&'a mut Vec<&'a str>, &'a str)` borrows its list for as long as the list's own
//! strings live, whoever calls it: the list cannot be read after. `Fn(&'static str)` takes no
//! local's borrow.
fn ask_named(f: impl FnOnce(&dyn for<'a> Fn(&'a mut Vec<&'a str>, &'a str)) -> usize) -> usize {
    f(&push)
}

fn push<'a>(list: &mut Vec<&'a str>, text: &'a str) {
    list.push(text)
}

fn ask_kept(keep: impl Fn(&dyn Fn(&'static str) -> usize) -> usize) -> usize {
    keep(&|text| text.len())
}

fn main() {
    let named = |m: &dyn for<'a> Fn(&'a mut Vec<&'a str>, &'a str)| {
        let mut list = Vec::new();
        m(&mut list, "x");
        list.len()
    };
    println!("{}", ask_named(named));
    let keep = |m: &dyn Fn(&'static str) -> usize| {
        let local = String::from("x");
        m(&local)
    };
    println!("{}", ask_kept(keep));
}
