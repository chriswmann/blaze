//! What a proc macro is given of a fragment blaze put parentheses round ([`Delim::Operand`]).
//!
//! rustc passes a fragment on in one `None`-delimited group and writes no parentheses. Blaze
//! writes `None` and, inside it, the operand's parentheses the parser reads. An item's text
//! keeps the parentheses alone ([`crate::origin_column::TextMark::operand`]), so a stream lexed
//! from it has no `None` group round them.

use blaze_own::{AVec, Alloc};

use crate::tokens::{Delim, TokenKind};

/// The groups open at a token of a stream read in order.
pub struct ShownGroups<'a> {
    /// Whether the macro is given each open group.
    open: AVec<'a, bool>,
    /// The token before opened a `None` group.
    opened: bool,
}

impl<'a> ShownGroups<'a> {
    pub fn new_in(alloc: Alloc<'a>) -> ShownGroups<'a> {
        ShownGroups { open: AVec::new_in(alloc), opened: false }
    }

    /// The next token's kind as a proc macro is given it: an operand's parentheses are a `None`
    /// group, or no token at the start of one, which is the group rustc passes the fragment in.
    pub fn next(&mut self, kind: TokenKind) -> Option<TokenKind> {
        let opened = core::mem::replace(&mut self.opened, kind == TokenKind::Open(Delim::Invisible));
        match kind {
            TokenKind::Open(delim) => {
                let shown = delim != Delim::Operand || !opened;
                self.open.push(shown);
                shown.then_some(TokenKind::Open(given(delim)))
            }
            TokenKind::Close(delim) => {
                let shown = self.open.pop().unwrap_or(true);
                shown.then_some(TokenKind::Close(given(delim)))
            }
            kind => Some(kind),
        }
    }
}

fn given(delim: Delim) -> Delim {
    match delim {
        Delim::Operand => Delim::Invisible,
        delim => delim,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::String;

    use super::*;

    /// `[` `]` are a `None` group's delimiters, `<` `>` an operand's.
    fn shown(stream: &str) -> String {
        let mut groups = ShownGroups::new_in(blaze_own::testing::heap().alloc());
        let mut out = String::new();
        for char in stream.chars() {
            let kind = match char {
                '[' => TokenKind::Open(Delim::Invisible),
                ']' => TokenKind::Close(Delim::Invisible),
                '<' => TokenKind::Open(Delim::Operand),
                '>' => TokenKind::Close(Delim::Operand),
                char => TokenKind::Punct { char, spacing: crate::tokens::Spacing::Alone },
            };
            match groups.next(kind) {
                None => {}
                Some(TokenKind::Open(delim)) => {
                    assert_eq!(delim, Delim::Invisible);
                    out.push('[');
                }
                Some(TokenKind::Close(delim)) => {
                    assert_eq!(delim, Delim::Invisible);
                    out.push(']');
                }
                Some(_) => out.push(char),
            }
        }
        out
    }

    /// One `None` group per fragment, whether the stream is the expansion's (its groups kept) or
    /// lexed from the item's text (its operands' parentheses alone), a fragment inside another
    /// included.
    #[test]
    fn a_fragment_is_one_none_group() {
        assert_eq!(shown("[<1+2>]"), "[1+2]");
        assert_eq!(shown("<1+2>"), "[1+2]");
        assert_eq!(shown("[<a+[<1+2>]>]"), "[a+[1+2]]");
        assert_eq!(shown("<a+<1+2>>"), "[a+[1+2]]");
        assert_eq!(shown("[&<a+b>]"), "[&[a+b]]");
    }
}
