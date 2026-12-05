//! Splits a mutator path into tokens.
//!
//! Hand-written rather than generated with `logos` (which the GROQ lexer
//! uses): `@sanity/mutator` tries its token kinds as ordered alternatives,
//! first match wins (symbols, then names, then numbers, then quoted
//! strings), each with its own hand-rolled scanner (the number scanner, for
//! one, consumes its run before checking it), while `logos` picks the
//! longest match over regular patterns. Matching that exactly would need
//! callbacks re-implementing the same scanners, so `logos` would not make
//! this lexer simpler, only harder to compare with the original.

use liberty_value::Str;

use crate::error::{Error, Span};
use crate::path::token::{Quote, SymbolClass, Token, TokenKind};

/// Symbols in matching order: longer symbols come before their prefixes.
const SYMBOLS: &[(SymbolClass, &[&str])] = &[
    (SymbolClass::Operator, &["..", ".", ",", ":", "?"]),
    (SymbolClass::Comparator, &[">=", "<=", "<", ">", "==", "!="]),
    (SymbolClass::Keyword, &["$", "@"]),
    (SymbolClass::Boolean, &["true", "false"]),
    (SymbolClass::Paren, &["[", "]"]),
];

/// Tokenizes a mutator path.
pub fn tokenize(path: &str) -> Result<Vec<Token>, Error> {
    Lexer {
        source: path,
        pos: 0,
    }
    .run()
}

struct Lexer<'a> {
    source: &'a str,
    pos: usize,
}

fn is_attribute_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

impl Lexer<'_> {
    fn run(mut self) -> Result<Vec<Token>, Error> {
        let mut tokens = Vec::new();
        while !self.at_end() {
            self.skip_spaces();
            let start = self.pos;
            let kind = match self.symbol() {
                Some(kind) => Some(kind),
                None => match self.identifier() {
                    Some(kind) => Some(kind),
                    None => match self.number()? {
                        Some(kind) => Some(kind),
                        None => self.quoted()?,
                    },
                },
            };
            let Some(kind) = kind else {
                return Err(self.error(start, "invalid token"));
            };
            tokens.push(Token {
                kind,
                span: Span::new(start, self.pos),
            });
        }
        Ok(tokens)
    }

    fn at_end(&self) -> bool {
        self.pos >= self.source.len()
    }

    fn peek(&self) -> Option<char> {
        self.source[self.pos..].chars().next()
    }

    fn rest(&self) -> &str {
        &self.source[self.pos..]
    }

    fn error(&self, at: usize, message: &str) -> Error {
        let width = self.source[at..].chars().next().map_or(0, char::len_utf8);
        Error::PathSyntax {
            path: self.source.to_owned(),
            span: Span::new(at, at + width),
            message: message.to_owned(),
        }
    }

    fn skip_spaces(&mut self) {
        while self.peek() == Some(' ') {
            self.pos += 1;
        }
    }

    fn symbol(&mut self) -> Option<TokenKind> {
        // Most tokens are names: rule them out without scanning the table.
        let first = *self.source.as_bytes().get(self.pos)?;
        if !matches!(
            first,
            b'.' | b','
                | b':'
                | b'?'
                | b'>'
                | b'<'
                | b'='
                | b'!'
                | b'$'
                | b'@'
                | b'['
                | b']'
                | b't'
                | b'f'
        ) {
            return None;
        }
        for (class, patterns) in SYMBOLS {
            for symbol in *patterns {
                if self.try_consume(symbol) {
                    return Some(TokenKind::Symbol {
                        class: *class,
                        symbol,
                    });
                }
            }
        }
        None
    }

    /// Consumes `symbol` if the input continues with it. A word-like symbol
    /// (`true`) only matches when it is not the start of a longer name
    /// (`trueish`).
    fn try_consume(&mut self, symbol: &str) -> bool {
        let rest = self.rest();
        if !rest.starts_with(symbol) {
            return false;
        }
        let word_like = symbol.chars().next().is_some_and(is_attribute_char);
        if word_like
            && rest[symbol.len()..]
                .chars()
                .next()
                .is_some_and(is_attribute_char)
        {
            return false;
        }
        self.pos += symbol.len();
        true
    }

    fn identifier(&mut self) -> Option<TokenKind> {
        let rest = self.rest();
        let first = rest.chars().next()?;
        if !(first.is_ascii_alphabetic() || first == '_') {
            return None;
        }
        let len = rest
            .char_indices()
            .find(|(_, c)| !is_attribute_char(*c))
            .map_or(rest.len(), |(i, _)| i);
        let name = Str::from(&rest[..len]);
        self.pos += len;
        Some(TokenKind::Identifier(name))
    }

    /// A number token: `-?\d+(\.\d*)?`, which always parses as an `f64`.
    fn number(&mut self) -> Result<Option<TokenKind>, Error> {
        let start = self.pos;
        let negative = self.peek() == Some('-');
        if negative {
            self.pos += 1;
        }
        let digits_start = self.pos;
        let mut dot_seen = false;
        let mut digit_seen = false;
        let source = self.source;
        for c in source[self.pos..].chars() {
            if c == '.' && !dot_seen && digit_seen {
                dot_seen = true;
            } else {
                digit_seen = true;
                if !c.is_ascii_digit() {
                    break;
                }
            }
            self.pos += 1;
        }
        let digits = &self.source[digits_start..self.pos];
        if digits.is_empty() {
            self.pos = start;
            return Ok(None);
        }
        // The scan above admits only `\d+(\.\d*)?`, so this cannot fail; if
        // it ever does, the path is rejected rather than read as a wrong number.
        let magnitude = digits
            .parse::<f64>()
            .map_err(|error| self.error(digits_start, &format!("number {digits:?}: {error}")))?;
        Ok(Some(TokenKind::Number {
            value: if negative { -magnitude } else { magnitude },
            raw: Str::from(&self.source[start..self.pos]),
        }))
    }

    fn quoted(&mut self) -> Result<Option<TokenKind>, Error> {
        let quote = match self.peek() {
            Some('\'') => Quote::Single,
            Some('"') => Quote::Double,
            _ => return Ok(None),
        };
        let delimiter = if quote == Quote::Single { '\'' } else { '"' };
        self.pos += 1;
        let content_start = self.pos;
        let mut value = String::new();
        let mut escape = false;
        for c in self.source[content_start..].chars() {
            if escape {
                escape = false;
                value.push(c);
            } else if c == '\\' {
                escape = true;
            } else if c == delimiter {
                break;
            } else {
                value.push(c);
            }
            self.pos += c.len_utf8();
        }
        let consumed = self.pos > content_start;
        if self.at_end() {
            return Err(self.error(self.pos, &format!("expected {delimiter} at end of path")));
        }
        self.pos += 1;
        Ok(Some(TokenKind::Quoted {
            value: consumed.then(|| Str::from(value)),
            quote,
        }))
    }
}
