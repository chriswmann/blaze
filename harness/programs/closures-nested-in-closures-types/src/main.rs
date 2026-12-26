//! Parsers over tuples of parsers, each a closure whose type names its list twice (its own
//! arguments and its captures), nested fourteen deep: written out as a tree the type doubles
//! at each level, as in `sqlformat`'s `alt` of `alt`s.
trait Alt<I, O> {
    fn choice(&mut self, input: I) -> Result<(I, O), I>;
}

macro_rules! alts {
    ($($name:ident)+) => {
        impl<I: Clone, O, $($name: FnMut(I) -> Result<(I, O), I>),+> Alt<I, O> for ($($name,)+) {
            #[allow(non_snake_case)]
            fn choice(&mut self, input: I) -> Result<(I, O), I> {
                let ($($name,)+) = self;
                $(if let Ok(done) = $name(input.clone()) { return Ok(done); })+
                Err(input)
            }
        }
    };
}
alts!(A B C D E);

fn alt<I: Clone, O, L: Alt<I, O>>(mut list: L) -> impl FnMut(I) -> Result<(I, O), I> {
    move |input: I| list.choice(input)
}

fn tag<'a>(word: &'static str) -> impl Fn(&'a str) -> Result<(&'a str, &'a str), &'a str> {
    move |input: &'a str| match input.strip_prefix(word) {
        Some(rest) => Ok((rest, &input[..word.len()])),
        None => Err(input),
    }
}

fn end(input: &str) -> Result<(&str, ()), &str> {
    if input.starts_with(|c: char| c.is_alphanumeric()) { Err(input) } else { Ok((input, ())) }
}

fn before<I, O, P>(mut first: impl FnMut(I) -> Result<(I, O), I>, mut second: impl FnMut(I) -> Result<(I, P), I>) -> impl FnMut(I) -> Result<(I, O), I> {
    move |input: I| {
        let (rest, out) = first(input)?;
        second(rest).map(|(rest, _)| (rest, out))
    }
}

fn word(input: &str) -> Result<(&str, &str), &str> {
    alt((
        before(tag("W0a"), end),
        before(tag("W0b"), end),
        before(tag("W0c"), end),
        before(tag("W0d"), end),
        alt((
            before(tag("W1a"), end),
            before(tag("W1b"), end),
            before(tag("W1c"), end),
            before(tag("W1d"), end),
            alt((
                before(tag("W2a"), end),
                before(tag("W2b"), end),
                before(tag("W2c"), end),
                before(tag("W2d"), end),
                alt((
                    before(tag("W3a"), end),
                    before(tag("W3b"), end),
                    before(tag("W3c"), end),
                    before(tag("W3d"), end),
                    alt((
                        before(tag("W4a"), end),
                        before(tag("W4b"), end),
                        before(tag("W4c"), end),
                        before(tag("W4d"), end),
                        alt((
                            before(tag("W5a"), end),
                            before(tag("W5b"), end),
                            before(tag("W5c"), end),
                            before(tag("W5d"), end),
                            alt((
                                before(tag("W6a"), end),
                                before(tag("W6b"), end),
                                before(tag("W6c"), end),
                                before(tag("W6d"), end),
                                alt((
                                    before(tag("W7a"), end),
                                    before(tag("W7b"), end),
                                    before(tag("W7c"), end),
                                    before(tag("W7d"), end),
                                    alt((
                                        before(tag("W8a"), end),
                                        before(tag("W8b"), end),
                                        before(tag("W8c"), end),
                                        before(tag("W8d"), end),
                                        alt((
                                            before(tag("W9a"), end),
                                            before(tag("W9b"), end),
                                            before(tag("W9c"), end),
                                            before(tag("W9d"), end),
                                            alt((
                                                before(tag("W10a"), end),
                                                before(tag("W10b"), end),
                                                before(tag("W10c"), end),
                                                before(tag("W10d"), end),
                                                alt((
                                                    before(tag("W11a"), end),
                                                    before(tag("W11b"), end),
                                                    before(tag("W11c"), end),
                                                    before(tag("W11d"), end),
                                                    alt((
                                                        before(tag("W12a"), end),
                                                        before(tag("W12b"), end),
                                                        before(tag("W12c"), end),
                                                        before(tag("W12d"), end),
                                                        alt((
                                                            before(tag("W13a"), end),
                                                            before(tag("W13b"), end),
                                                            before(tag("W13c"), end),
                                                            before(tag("W13d"), end),
                                                            before(tag("LAST"), end),
                                                        )),
                                                    )),
                                                )),
                                            )),
                                        )),
                                    )),
                                )),
                            )),
                        )),
                    )),
                )),
            )),
        )),
    ))(input)
}

fn main() {
    for text in ["W0a rest", "W7c;", "W13d", "LAST one", "LASTone", "W5bx", "none"] {
        println!("{text:?} {:?}", word(text));
    }
}
