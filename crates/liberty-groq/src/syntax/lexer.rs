//! Turns query text into a spanned token stream.

use std::ops::Range;

use logos::Logos;

use super::error::{ErrorKind, SyntaxError};
use super::span::{SourceLen, Span};
use super::token::{LexError, Token};

/// A lexed query: its tokens with their byte spans, and its checked length.
#[derive(Debug)]
pub(crate) struct Lexed<'src> {
    pub(crate) tokens: Vec<(Token<'src>, Span)>,
    pub(crate) len: SourceLen,
}

/// Lexes `src` into tokens with their byte spans; comments and whitespace
/// are dropped. A query over `u32::MAX` bytes is
/// [`ErrorKind::QueryTooLong`]. O(length).
pub(crate) fn tokenize(src: &str) -> Result<Lexed<'_>, SyntaxError> {
    let len = SourceLen::of(src)?;
    let mut lexer = Token::lexer(src);
    // Grown as tokens come: a capacity from the text length would reserve
    // about 12 bytes of tokens per byte of a long string literal (SEC-1).
    let mut tokens = Vec::new();
    while let Some(result) = lexer.next() {
        let range = lexer.span();
        match result {
            Ok(token) => tokens.push((token, len.span(range))),
            Err(err) => return Err(lex_error(err, range, lexer.slice(), len)),
        }
    }
    Ok(Lexed { tokens, len })
}

/// `err` at the byte range `token` of the query, whose text is `slice`.
fn lex_error(err: LexError, token: Range<usize>, slice: &str, len: SourceLen) -> SyntaxError {
    match err {
        LexError::Unrecognized => {
            let ch = slice.chars().next().unwrap_or('\u{FFFD}');
            // The first char of the token's own text, so within the query.
            let end = (token.start + ch.len_utf8()).min(token.end);
            SyntaxError::new(ErrorKind::UnexpectedChar(ch), len.span(token.start..end))
        }
        LexError::Invalid { kind, span } => SyntaxError::new(kind, len.span(span.unwrap_or(token))),
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::tokenize;
    use crate::syntax::error::{ErrorKind, SyntaxError};
    use crate::syntax::span::Span;
    use crate::syntax::token::Token;

    fn tokens(src: &str) -> Vec<Token<'_>> {
        match tokenize(src) {
            Ok(lexed) => lexed.tokens.into_iter().map(|(token, _)| token).collect(),
            Err(err) => panic!("{src:?} failed to lex: {err} at {:?}", err.span),
        }
    }

    fn error(src: &str) -> SyntaxError {
        match tokenize(src) {
            Ok(lexed) => panic!("{src:?} lexed to {:?}", lexed.tokens),
            Err(err) => err,
        }
    }

    #[test]
    fn lexes_numbers() {
        assert_eq!(tokens("1"), [Token::Int(1.0)]);
        assert_eq!(tokens("1.5"), [Token::Float(1.5)]);
        assert_eq!(
            tokens("1e3 2E-2 3.5e+1"),
            [Token::Float(1000.0), Token::Float(0.02), Token::Float(35.0)]
        );
        // No leading-dot numbers: `.5` is a member access the parser rejects.
        assert_eq!(tokens(".5"), [Token::Dot, Token::Int(5.0)]);
        // `1.` followed by a non-digit is an integer and a dot.
        assert_eq!(
            tokens("1.x"),
            [Token::Int(1.0), Token::Dot, Token::Ident("x")]
        );
        assert_eq!(
            tokens("1..2"),
            [Token::Int(1.0), Token::DotDot, Token::Int(2.0)]
        );
        assert_eq!(
            tokens("0...10"),
            [Token::Int(0.0), Token::DotDotDot, Token::Int(10.0)]
        );
        let err = error("1e");
        assert_eq!(err.kind, ErrorKind::MissingExponentDigits);
        assert_eq!(err.span, Span::new(0, 2));
        assert_eq!(error("x + 2.5E+").span, Span::new(4, 9));
    }

    #[test]
    fn lexes_string_escapes() {
        assert_eq!(tokens(r#""a\"b""#), [Token::Str(Cow::Borrowed("a\"b"))]);
        assert_eq!(tokens("'é'"), [Token::Str(Cow::Borrowed("é"))]);
        assert_eq!(tokens(r#""😀""#), [Token::Str(Cow::Borrowed("😀"))]);
        assert_eq!(
            tokens(r#""😀" '\u{e9}'"#),
            [
                Token::Str(Cow::Borrowed("😀")),
                Token::Str(Cow::Borrowed("é"))
            ]
        );
        assert_eq!(
            tokens(r#""// not a comment""#),
            [Token::Str(Cow::Borrowed("// not a comment"))]
        );
        let err = error(r#"x == "a\qb""#);
        assert_eq!(err.kind, ErrorKind::InvalidEscape('q'));
        assert_eq!(err.span, Span::new(7, 9));
    }

    #[test]
    fn lexes_params_and_ops() {
        assert_eq!(tokens("$a $_b1"), [Token::Param("a"), Token::Param("_b1")]);
        assert_eq!(
            tokens("-> ... .. => != <= ** == >= && || :: ="),
            [
                Token::Arrow,
                Token::DotDotDot,
                Token::DotDot,
                Token::FatArrow,
                Token::NotEq,
                Token::LtEq,
                Token::StarStar,
                Token::EqEq,
                Token::GtEq,
                Token::AndAnd,
                Token::OrOr,
                Token::ColonColon,
                Token::Eq,
            ]
        );
        assert_eq!(
            tokens("^.^@*|!"),
            [
                Token::Caret,
                Token::Dot,
                Token::Caret,
                Token::At,
                Token::Star,
                Token::Pipe,
                Token::Bang,
            ]
        );
        assert_eq!(
            tokens("a->b"),
            [Token::Ident("a"), Token::Arrow, Token::Ident("b")]
        );
        assert_eq!(
            tokens("a-1"),
            [Token::Ident("a"), Token::Minus, Token::Int(1.0)]
        );
        let err = error("$ == 1");
        assert_eq!(err.kind, ErrorKind::MissingParamName);
        assert_eq!(err.span, Span::new(0, 1));
        let err = error("a & b");
        assert_eq!(err.kind, ErrorKind::UnexpectedChar('&'));
        assert_eq!(err.span, Span::new(2, 3));
        assert_eq!(error("a # é").kind, ErrorKind::UnexpectedChar('#'));
        assert_eq!(error("€").span, Span::new(0, 3));
    }

    #[test]
    fn skips_comments() {
        assert_eq!(
            tokens("a // comment\n+ b // trailing"),
            [Token::Ident("a"), Token::Plus, Token::Ident("b")]
        );
        assert_eq!(tokens("\t\u{85}\u{A0}\u{B}\u{C}\r\n"), []);
        let spanned = tokenize("// x\n  foo").map(|lexed| lexed.tokens);
        assert_eq!(spanned, Ok(vec![(Token::Ident("foo"), Span::new(7, 10))]));
    }

    #[test]
    fn reports_unterminated_string_span() {
        let err = error(r#"*[name == "abc]"#);
        assert_eq!(err.kind, ErrorKind::UnterminatedString);
        assert_eq!(err.span, Span::new(10, 15));
        assert_eq!(error(r"'abc\").span, Span::new(0, 5));
    }

    proptest::proptest! {
        #[test]
        fn never_panics_and_spans_are_in_bounds(src in "\\PC{0,64}|[-+*/%=!<>&|.,:;()\\[\\]{}@^$\"'\\\\a-z0-9eE \\n]{0,64}") {
            if let Ok(lexed) = tokenize(&src) {
                for (_, span) in lexed.tokens {
                    proptest::prop_assert!(span.start <= span.end);
                    proptest::prop_assert!(src.get(std::ops::Range::<usize>::from(span)).is_some());
                }
            }
        }
    }
}
