//! The flat token view of one lexed `.rs` file: every token in source order
//! (groups as `Open`/`Close` markers), every literal's value, and every
//! comment. Comments are what lies between tokens (the lexer has already
//! accepted the file, so a gap holds only whitespace and comments) plus the
//! doc comments, which the lexer turns into `#[doc = "…"]` tokens spanning
//! the comment. Token-level rules (attributes, `cfg`, `include!`,
//! `concat!`, literals) scan this list linearly; nothing re-lexes.

use proc_macro2::{Delimiter, Spacing, Span, TokenStream, TokenTree};

use super::lines::LineIndex;

/// A bracket kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delim {
    Paren,
    Bracket,
    Brace,
    /// An invisible group (never produced by the lexer).
    None,
}

/// What a token is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokKind {
    Ident,
    /// A punctuation character; `joint` when the next one continues it (`::`).
    Punct {
        ch: char,
        joint: bool,
    },
    /// A literal; its value is `RustTokens::literals[index]`.
    Lit {
        index: usize,
    },
    Open(Delim),
    Close(Delim),
}

/// One token: its kind, the line it starts on and its byte range.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tok {
    pub(crate) kind: TokKind,
    pub(crate) line: u32,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// What a literal holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LitKind {
    /// `"…"`, `r#"…"#`, `b"…"`, `c"…"`: the value is the unescaped text.
    Str,
    /// `'c'`, `b'c'`: the value is the character.
    Char,
    /// Integers and floats: the value is the text as written.
    Number,
}

/// One literal's value.
#[derive(Clone, Debug)]
pub(crate) struct Literal {
    pub(crate) kind: LitKind,
    pub(crate) line: u32,
    pub(crate) value: String,
}

/// One comment (`//`, `/* */`, or a doc comment) and the lines it covers.
#[derive(Clone, Debug)]
pub(crate) struct Comment {
    pub(crate) first: u32,
    pub(crate) last: u32,
    pub(crate) text: String,
}

/// The flat token view of a file.
#[derive(Debug, Default)]
pub(crate) struct RustTokens {
    pub(crate) toks: Vec<Tok>,
    pub(crate) literals: Vec<Literal>,
    pub(crate) comments: Vec<Comment>,
}

impl RustTokens {
    /// Flattens `stream`, lexed from `text`.
    pub(crate) fn flatten(stream: &TokenStream, text: &str, lines: &LineIndex) -> Self {
        let mut out = Self::default();
        let mut builder = Builder {
            text,
            lines,
            out: &mut out,
            covered: 0,
        };
        builder.stream(stream);
        builder.gap(text.len());
        out
    }

    /// The token at `at`, if any.
    pub(crate) fn get(&self, at: usize) -> Option<&Tok> {
        self.toks.get(at)
    }

    /// The literal of token `tok`, if it is one.
    pub(crate) fn literal(&self, tok: &Tok) -> Option<&Literal> {
        match tok.kind {
            TokKind::Lit { index } => self.literals.get(index),
            _ => None,
        }
    }

    /// The index just past the group that opens at `open` (or `open + 1`
    /// when `open` is no opening bracket).
    pub(crate) fn skip_group(&self, open: usize) -> usize {
        let Some(TokKind::Open(_)) = self.toks.get(open).map(|t| t.kind) else {
            return open + 1;
        };
        let mut depth = 0_usize;
        for (at, tok) in self.toks.iter().enumerate().skip(open) {
            match tok.kind {
                TokKind::Open(_) => depth += 1,
                TokKind::Close(_) => {
                    depth -= 1;
                    if depth == 0 {
                        return at + 1;
                    }
                }
                _ => {}
            }
        }
        self.toks.len()
    }
}

struct Builder<'a> {
    text: &'a str,
    lines: &'a LineIndex,
    out: &'a mut RustTokens,
    /// The byte offset up to which the text is accounted for.
    covered: usize,
}

impl Builder<'_> {
    fn stream(&mut self, stream: &TokenStream) {
        // Tokens still to skip of a doc comment (`!` and `[doc = "…"]`).
        let mut skip = 0_usize;
        for tree in stream.clone() {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            match tree {
                TokenTree::Group(group) => {
                    let delim = match group.delimiter() {
                        Delimiter::Parenthesis => Delim::Paren,
                        Delimiter::Bracket => Delim::Bracket,
                        Delimiter::Brace => Delim::Brace,
                        Delimiter::None => Delim::None,
                    };
                    self.push(TokKind::Open(delim), group.span_open());
                    self.stream(&group.stream());
                    self.push(TokKind::Close(delim), group.span_close());
                }
                TokenTree::Ident(ident) => self.push(TokKind::Ident, ident.span()),
                TokenTree::Punct(punct) => {
                    let range = punct.span().byte_range();
                    let source = &self.text[range.clone()];
                    if punct.as_char() == '#' && source.starts_with('/') {
                        self.gap(range.start);
                        self.comment(range.start, range.end);
                        self.covered = range.end;
                        let inner = source.starts_with("//!") || source.starts_with("/*!");
                        skip = if inner { 2 } else { 1 };
                        continue;
                    }
                    let joint = punct.spacing() == Spacing::Joint;
                    self.push(
                        TokKind::Punct {
                            ch: punct.as_char(),
                            joint,
                        },
                        punct.span(),
                    );
                }
                TokenTree::Literal(literal) => {
                    let span = literal.span();
                    let index = self.out.literals.len();
                    let value = literal_value(&literal);
                    let line = self.lines.line_of(span.byte_range().start);
                    self.out.literals.push(Literal {
                        kind: value.0,
                        line,
                        value: value.1,
                    });
                    self.push(TokKind::Lit { index }, span);
                }
            }
        }
    }

    fn push(&mut self, kind: TokKind, span: Span) {
        let range = span.byte_range();
        self.gap(range.start);
        self.covered = self.covered.max(range.end);
        self.out.toks.push(Tok {
            kind,
            line: self.lines.line_of(range.start),
            start: range.start,
            end: range.end,
        });
    }

    /// Records the comments between the covered text and `until`.
    fn gap(&mut self, until: usize) {
        if until <= self.covered {
            return;
        }
        let gap = &self.text[self.covered..until];
        let base = self.covered;
        let mut at = 0;
        while let Some(found) = gap[at..].find('/') {
            let start = at + found;
            let rest = &gap[start..];
            let len = if rest.starts_with("//") {
                rest.find('\n').unwrap_or(rest.len())
            } else if rest.starts_with("/*") {
                block_comment_len(rest)
            } else {
                1
            };
            if len > 1 {
                self.comment(base + start, base + start + len);
            }
            at = start + len.max(1);
        }
        self.covered = until;
    }

    fn comment(&mut self, start: usize, end: usize) {
        let text = self.text[start..end].to_owned();
        self.out.comments.push(Comment {
            first: self.lines.line_of(start),
            last: self.lines.line_of(end.saturating_sub(1).max(start)),
            text,
        });
    }
}

/// The length of the (nested) block comment at the start of `text`.
fn block_comment_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let (mut depth, mut at) = (0_usize, 0);
    while at + 1 < bytes.len() {
        match (bytes[at], bytes[at + 1]) {
            (b'/', b'*') => {
                depth += 1;
                at += 2;
            }
            (b'*', b'/') => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    return at;
                }
            }
            _ => at += 1,
        }
    }
    text.len()
}

/// The kind and value of a literal token.
fn literal_value(literal: &proc_macro2::Literal) -> (LitKind, String) {
    match syn::Lit::new(literal.clone()) {
        syn::Lit::Str(s) => (LitKind::Str, s.value()),
        syn::Lit::ByteStr(s) => (
            LitKind::Str,
            String::from_utf8_lossy(&s.value()).into_owned(),
        ),
        syn::Lit::CStr(s) => (
            LitKind::Str,
            String::from_utf8_lossy(s.value().as_bytes()).into_owned(),
        ),
        syn::Lit::Char(c) => (LitKind::Char, c.value().to_string()),
        syn::Lit::Byte(b) => (LitKind::Char, char::from(b.value()).to_string()),
        syn::Lit::Int(i) => (LitKind::Number, i.base10_digits().to_owned()),
        syn::Lit::Float(f) => (LitKind::Number, f.base10_digits().to_owned()),
        _ => (LitKind::Number, literal.to_string()),
    }
}
