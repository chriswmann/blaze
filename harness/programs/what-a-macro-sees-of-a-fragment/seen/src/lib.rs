use proc_macro::{Literal, TokenStream, TokenTree};

fn shown(tokens: TokenStream) -> String {
    let one = |tree| match tree {
        TokenTree::Group(group) => format!("{:?}[{}]", group.delimiter(), shown(group.stream())),
        tree => tree.to_string(),
    };
    tokens.into_iter().map(one).collect::<Vec<_>>().join(" ")
}

/// The input's trees, each group by its delimiter.
#[proc_macro]
pub fn seen(input: TokenStream) -> TokenStream {
    TokenTree::from(Literal::string(&shown(input))).into()
}

/// A constant holding what a derive is given.
#[proc_macro_derive(Seen)]
pub fn derive_seen(input: TokenStream) -> TokenStream {
    format!("const DERIVED: &str = {:?};", shown(input)).parse().unwrap()
}
