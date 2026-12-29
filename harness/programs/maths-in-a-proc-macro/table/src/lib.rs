//! C's maths functions, which std's `f64` and `f32` methods call, reached from a macro's module.
use proc_macro::{Literal, TokenStream, TokenTree};

#[proc_macro]
pub fn table(input: TokenStream) -> TokenStream {
    let text = input.to_string();
    let x: f64 = text.trim().parse().expect("a number");
    let y = x as f32;
    let rows = [
        ("log2", x.log2(), y.log2()),
        ("ln", x.ln(), y.ln()),
        ("log10", x.log10(), y.log10()),
        ("exp", x.exp(), y.exp()),
        ("exp2", x.exp2(), y.exp2()),
        ("powf", x.powf(1.5), y.powf(1.5)),
        ("sin", x.sin(), y.sin()),
        ("cos", x.cos(), y.cos()),
        ("tan", x.tan(), y.tan()),
        ("atan2", x.atan2(2.0), y.atan2(2.0)),
        ("tanh", x.tanh(), y.tanh()),
        ("hypot", x.hypot(4.0), y.hypot(4.0)),
        ("cbrt", x.cbrt(), y.cbrt()),
        ("sqrt", x.sqrt(), y.sqrt()),
    ];
    let lines: Vec<String> = rows.iter().map(|(name, wide, narrow)| format!("{name} {wide:.6} {narrow:.3}")).collect();
    TokenTree::from(Literal::string(&lines.join("\n"))).into()
}
