//! A closure whose annotated parameter is itself callable, held in a local and passed on to a
//! higher-ranked bound: each region inside `dyn Fn(&str) -> R` is one variable wherever the type
//! says it (the arguments, their copy in the `Output` clause, the output).
fn ask(f: impl FnOnce(&dyn Fn(&str) -> usize) -> usize) -> usize {
    f(&|text| text.len())
}
fn ask_two(f: impl FnOnce(&dyn Fn(&str, bool) -> Option<usize>, &dyn Fn(&u8) -> u8) -> usize) -> usize {
    f(&|text, yes| yes.then(|| text.len()), &|n| n + 1)
}
fn ask_box(f: impl FnOnce(Box<dyn Fn(&str) -> usize>) -> usize) -> usize {
    f(Box::new(|text| text.len()))
}

fn main() {
    let rows = vec![("ab".to_string(), false), ("abc".to_string(), true)];
    let one = |m: &dyn Fn(&str) -> usize| m("four") + rows.len();
    println!("{}", ask(one));
    let two = |m: &dyn Fn(&str, bool) -> Option<usize>, n: &dyn Fn(&u8) -> u8| {
        rows.iter().find_map(|(text, yes)| m(text, *yes)).unwrap_or(0) + usize::from(n(&4))
    };
    println!("{}", ask_two(two));
    let boxed = |m: Box<dyn Fn(&str) -> usize>| m("seven");
    println!("{}", ask_box(boxed));
}
