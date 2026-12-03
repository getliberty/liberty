//! GROQ tokens (GROQ spec §2 "Syntax").
//!
//! Keywords (`in`, `match`, `asc`, `desc`, `fn`, `null`, `true`, `false`) are
//! contextual: they lex as [`Token::Ident`] and the parser gives them meaning.

use std::borrow::Cow;
use std::ops::Range;

use logos::{Lexer, Logos};

use super::error::ErrorKind;
use super::string::{self, ScanError};

/// The contextual keywords: an attribute with one of these names must be
/// written `@["name"]`, never bare.
const KEYWORDS: [&str; 8] = ["true", "false", "null", "in", "match", "asc", "desc", "fn"];

/// Whether `name` may be written as a bare attribute: one [`Token::Ident`]
/// (`[A-Za-z_][A-Za-z0-9_]*`) that is not a keyword. O(length).
pub fn is_plain_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !KEYWORDS.contains(&name)
}

/// A lexer failure, converted into a [`SyntaxError`](super::SyntaxError) by
/// [`tokenize`](super::tokenize).
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum LexError {
    /// No token matches the input at this point.
    #[default]
    Unrecognized,
    /// A token matched but is malformed; `span`, a byte range of the
    /// query, overrides the token's span.
    Invalid {
        kind: ErrorKind,
        span: Option<Range<usize>>,
    },
}

impl LexError {
    const fn invalid(kind: ErrorKind) -> Self {
        Self::Invalid { kind, span: None }
    }
}

/// One GROQ token. Identifiers and parameters borrow from the query text;
/// strings borrow unless they contain escapes.
#[derive(Logos, Debug, Clone, PartialEq)]
#[logos(error = LexError)]
#[logos(skip r"[\t\n\x0B\x0C\r \u{85}\u{A0}]+")]
#[logos(skip(r"//[^\n]*", allow_greedy = true))]
pub(crate) enum Token<'src> {
    #[regex("[A-Za-z_][A-Za-z0-9_]*")]
    Ident(&'src str),
    #[regex("[0-9]+", number)]
    Int(f64),
    #[regex(r"[0-9]+\.[0-9]+([eE][+-]?[0-9]*)?|[0-9]+[eE][+-]?[0-9]*", number)]
    Float(f64),
    #[regex("[\"']", string)]
    Str(Cow<'src, str>),
    /// `$name`, holding `name`.
    #[regex(r"\$[A-Za-z_][A-Za-z0-9_]*", |lex| &lex.slice()[1..])]
    #[token("$", missing_param_name)]
    Param(&'src str),

    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("*")]
    Star,
    #[token("**")]
    StarStar,
    #[token("/")]
    Slash,
    #[token("%")]
    Percent,
    #[token("==")]
    EqEq,
    #[token("!=")]
    NotEq,
    #[token("<")]
    Lt,
    #[token("<=")]
    LtEq,
    #[token(">")]
    Gt,
    #[token(">=")]
    GtEq,
    #[token("&&")]
    AndAnd,
    #[token("||")]
    OrOr,
    #[token("!")]
    Bang,
    #[token("|")]
    Pipe,
    #[token("=")]
    Eq,
    #[token("=>")]
    FatArrow,
    #[token("->")]
    Arrow,
    #[token(".")]
    Dot,
    #[token("..")]
    DotDot,
    #[token("...")]
    DotDotDot,
    #[token(",")]
    Comma,
    #[token(":")]
    Colon,
    #[token("::")]
    ColonColon,
    #[token(";")]
    Semicolon,
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token("@")]
    At,
    #[token("^")]
    Caret,
}

impl Token<'_> {
    /// A short human description for "expected X, found Y" messages.
    pub(crate) const fn describe(&self) -> &'static str {
        match self {
            Self::Ident(_) => "identifier",
            Self::Int(_) | Self::Float(_) => "number",
            Self::Str(_) => "string",
            Self::Param(_) => "parameter",
            Self::Plus => "`+`",
            Self::Minus => "`-`",
            Self::Star => "`*`",
            Self::StarStar => "`**`",
            Self::Slash => "`/`",
            Self::Percent => "`%`",
            Self::EqEq => "`==`",
            Self::NotEq => "`!=`",
            Self::Lt => "`<`",
            Self::LtEq => "`<=`",
            Self::Gt => "`>`",
            Self::GtEq => "`>=`",
            Self::AndAnd => "`&&`",
            Self::OrOr => "`||`",
            Self::Bang => "`!`",
            Self::Pipe => "`|`",
            Self::Eq => "`=`",
            Self::FatArrow => "`=>`",
            Self::Arrow => "`->`",
            Self::Dot => "`.`",
            Self::DotDot => "`..`",
            Self::DotDotDot => "`...`",
            Self::Comma => "`,`",
            Self::Colon => "`:`",
            Self::ColonColon => "`::`",
            Self::Semicolon => "`;`",
            Self::LParen => "`(`",
            Self::RParen => "`)`",
            Self::LBracket => "`[`",
            Self::RBracket => "`]`",
            Self::LBrace => "`{`",
            Self::RBrace => "`}`",
            Self::At => "`@`",
            Self::Caret => "`^`",
        }
    }
}

/// A lone `$` with no name after it.
fn missing_param_name<'src>(_: &Lexer<'src, Token<'src>>) -> Result<&'src str, LexError> {
    Err(LexError::invalid(ErrorKind::MissingParamName))
}

/// Parses a numeric literal; a dangling exponent marker (`1e`, `2.5E+`) is an error.
fn number<'src>(lex: &Lexer<'src, Token<'src>>) -> Result<f64, LexError> {
    let text = lex.slice();
    if text.ends_with(['e', 'E', '+', '-']) {
        return Err(LexError::invalid(ErrorKind::MissingExponentDigits));
    }
    text.parse()
        .map_err(|source| LexError::invalid(ErrorKind::MalformedNumber(source)))
}

/// Lexes a string literal whose opening quote was just matched.
fn string<'src>(lex: &mut Lexer<'src, Token<'src>>) -> Result<Cow<'src, str>, LexError> {
    let quote = lex.slice().as_bytes().first().copied().unwrap_or(b'"');
    let rest = lex.remainder();
    let base = lex.span().end;
    match string::scan(rest, quote) {
        Ok((value, consumed)) => {
            lex.bump(consumed);
            Ok(value)
        }
        Err(err) => {
            lex.bump(rest.len());
            Err(match err {
                ScanError::Unterminated => LexError::invalid(ErrorKind::UnterminatedString),
                ScanError::Escape(kind, span) => LexError::Invalid {
                    kind,
                    span: Some(base + span.start..base + span.end),
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use logos::Logos;

    use super::{ErrorKind, KEYWORDS, LexError, Token, is_plain_identifier, number};

    proptest::proptest! {
        /// A plain identifier is exactly what lexes as one
        /// [`Token::Ident`] of the whole text, minus the keywords.
        #[test]
        fn plain_identifiers_are_whole_ident_tokens(name in "[A-Za-z0-9_ .é-]{0,6}") {
            let tokens: Vec<_> = Token::lexer(&name).collect();
            let one_ident = matches!(tokens.as_slice(), [Ok(Token::Ident(text))] if *text == name);
            proptest::prop_assert_eq!(
                is_plain_identifier(&name),
                one_ident && !KEYWORDS.contains(&name.as_str())
            );
        }
    }

    #[test]
    fn keywords_and_non_identifiers_are_not_plain() {
        for name in KEYWORDS.iter().copied().chain(["", "1a", "a-b", "a.b"]) {
            assert!(!is_plain_identifier(name), "{name:?}");
        }
        assert!(is_plain_identifier("inner") && is_plain_identifier("_fn"));
    }

    /// The number regexes match only text `f64` parses; should one ever
    /// match more, the failure keeps its cause instead of posing as an
    /// unexpected character.
    #[test]
    fn an_unparsable_number_keeps_its_cause() {
        // A fresh lexer's slice is empty, which `f64` rejects.
        let Err(LexError::Invalid { kind, span: None }) = number(&Token::lexer("")) else {
            panic!("an empty number literal parsed");
        };
        assert!(matches!(kind, ErrorKind::MalformedNumber(_)));
        assert!(kind.source().is_some());
    }
}
