//! Tokens of the mutator path language.

use liberty_value::{Str, Value};

use crate::error::Span;
use crate::path::ast::{node, number, text};

/// Which quote delimited a quoted token. Single quotes name attributes
/// (`['my-field']`), double quotes are string literals (`[_key=="abc"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quote {
    /// `'...'`
    Single,
    /// `"..."`
    Double,
}

/// The class of a symbol token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub enum SymbolClass {
    /// `..`, `.`, `,`, `:`, `?`
    Operator,
    /// `>=`, `<=`, `<`, `>`, `==`, `!=`
    Comparator,
    /// `$`, `@`
    Keyword,
    /// `true`, `false`
    Boolean,
    /// `[`, `]`
    Paren,
}

impl SymbolClass {
    fn name(self) -> &'static str {
        self.into()
    }
}

/// What a token is.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    /// A bare attribute name such as `title`.
    Identifier(Str),
    /// A number such as `7`, `-1` or `1.5`.
    Number {
        /// The value.
        value: f64,
        /// The source text.
        raw: Str,
    },
    /// A quoted string; `None` when nothing was between the quotes.
    Quoted {
        /// The unescaped content.
        value: Option<Str>,
        /// The delimiter.
        quote: Quote,
    },
    /// An operator, comparator, keyword, boolean or bracket.
    Symbol {
        /// The class of the symbol.
        class: SymbolClass,
        /// The symbol text.
        symbol: &'static str,
    },
}

/// A token and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    /// What the token is.
    pub kind: TokenKind,
    /// Its byte range in the path.
    pub span: Span,
}

impl Token {
    /// The token in `@sanity/mutator`'s JSON shape (as its tokenizer tests
    /// spell it).
    pub fn to_json(&self) -> Value {
        match &self.kind {
            TokenKind::Identifier(name) => {
                node([("type", text("identifier")), ("name", text(name))])
            }
            TokenKind::Number { value, raw } => node([
                ("type", text("number")),
                ("value", number(*value)),
                ("raw", text(raw)),
            ]),
            TokenKind::Quoted { value, quote } => node([
                ("type", text("quoted")),
                ("value", value.as_deref().map_or(Value::Null, text)),
                (
                    "quote",
                    text(match quote {
                        Quote::Single => "single",
                        Quote::Double => "double",
                    }),
                ),
            ]),
            TokenKind::Symbol { class, symbol } => {
                node([("type", text(class.name())), ("symbol", text(symbol))])
            }
        }
    }

    pub(crate) fn is_symbol(&self, symbol: &str) -> bool {
        matches!(&self.kind, TokenKind::Symbol { symbol: s, .. } if *s == symbol)
    }
}
