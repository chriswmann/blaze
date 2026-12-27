//! A macro's constant whose type holds a constant expression with `$crate` paths, used in a fn
//! whose block has a glob import: the glob may bind any word, so the expression is read in the
//! block, where its `$crate` must still be the macro's crate. The shape is tracing 0.1.44's
//! `FieldName<{ $crate::__macro_support::FieldName::len(..) }>`, met in h2's `recv_frame`.

enum Kind {
    First,
    Later,
}

fn event(kind: Kind, remaining: usize) -> (&'static str, usize) {
    use self::Kind::*;
    match kind {
        First => dep::event!(remaining = remaining),
        Later => dep::event!(kind.later = remaining + 1),
    }
}

fn main() {
    println!("{:?} {:?}", event(Kind::First, 1), event(Kind::Later, 1));
}
