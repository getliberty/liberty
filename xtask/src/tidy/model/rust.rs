//! One `.rs` file, lexed and parsed once: its text and lines, the flat
//! [`RustTokens`], the `syn` AST (or why it has none), its test lines, and
//! where it sits ([`CodeRoot`]).

use std::ops::Range;
use std::str::FromStr as _;

use camino::{Utf8Path, Utf8PathBuf};
use proc_macro2::TokenStream;

use super::lines::LineIndex;
use super::test_items::{TestItem, TestItemKind, test_items};
use super::tokens::{LitKind, RustTokens, Tok, TokKind};

/// Which source root holds a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodeRoot {
    /// `crates/<name>/src/`: product code.
    Product,
    /// `xtask/src/`: tooling, held to the error rules.
    Xtask,
    /// Anything else (tests, benches, build scripts, fixtures).
    Other,
}

impl CodeRoot {
    /// The root of `path`, and whether the file is test code by its place:
    /// a `tests.rs` or a file below a `tests/` directory inside the root.
    pub(crate) fn of(path: &Utf8Path) -> (Self, bool) {
        let parts: Vec<&str> = path.iter().collect();
        let (root, rest) = match parts.as_slice() {
            ["crates", _, "src", rest @ ..] => (Self::Product, rest),
            ["xtask", "src", rest @ ..] => (Self::Xtask, rest),
            _ => return (Self::Other, false),
        };
        let test = rest
            .split_last()
            .is_some_and(|(file, dirs)| *file == "tests.rs" || dirs.contains(&"tests"));
        (root, test)
    }
}

/// Why a file has no AST: the line and the parser's message.
#[derive(Clone, Debug)]
pub(crate) struct ParseFailure {
    pub(crate) line: u32,
    pub(crate) message: String,
}

/// One parsed `.rs` file.
pub(crate) struct RustFile {
    pub(crate) path: Utf8PathBuf,
    pub(crate) text: String,
    pub(crate) root: CodeRoot,
    /// A `tests.rs` or a file below `tests/` inside its [`CodeRoot`].
    pub(crate) test_file: bool,
    pub(crate) index: LineIndex,
    pub(crate) tokens: RustTokens,
    pub(crate) ast: Result<syn::File, ParseFailure>,
    /// The `#[cfg(test)]` items, in source order.
    test_items: Vec<TestItem>,
}

impl RustFile {
    /// Lexes and parses `text`, the file at `path` (relative to the root).
    pub(crate) fn parse(path: Utf8PathBuf, text: String) -> anyhow::Result<Self> {
        let index = LineIndex::new(&text)?;
        let (root, test_file) = CodeRoot::of(&path);
        let lexed = TokenStream::from_str(&without_shebang(&text));
        let (tokens, ast) = match lexed {
            Ok(stream) => {
                let tokens = RustTokens::flatten(&stream, &text, &index);
                let ast = syn::parse2::<syn::File>(stream).map_err(|error| ParseFailure {
                    line: index.line_of(error.span().byte_range().start),
                    message: error.to_string(),
                });
                (tokens, ast)
            }
            Err(error) => {
                let failure = ParseFailure {
                    line: u32::try_from(error.span().start().line)?,
                    message: error.to_string(),
                };
                (RustTokens::default(), Err(failure))
            }
        };
        // A file without an AST has no test items; the parse failure itself
        // is reported by the `rust-parse` rule.
        let test_items = if let Ok(file) = &ast {
            test_items(file, &index)
        } else {
            Vec::new()
        };
        Ok(Self {
            path,
            text,
            root,
            test_file,
            index,
            tokens,
            ast,
            test_items,
        })
    }

    /// Product code: below `crates/*/src/`, not a test file.
    pub(crate) fn is_product(&self) -> bool {
        self.root == CodeRoot::Product && !self.test_file
    }

    /// Product or tooling code (`crates/*/src/`, `xtask/src/`), not a test file.
    pub(crate) fn is_code(&self) -> bool {
        self.root != CodeRoot::Other && !self.test_file
    }

    /// Whether line `line` lies in a `#[cfg(test)]` item.
    pub(crate) fn is_test_line(&self, line: u32) -> bool {
        let after = self.test_items.partition_point(|item| item.first <= line);
        after > 0 && self.test_items[after - 1].last >= line
    }

    /// Whether `tok` lies inside a module, function, impl or struct that
    /// `#[cfg(test)]` gates (after that attribute).
    pub(crate) fn is_gated_test(&self, tok: &Tok) -> bool {
        let after = self
            .test_items
            .partition_point(|item| item.gated.0 <= tok.start);
        after > 0 && {
            let item = &self.test_items[after - 1];
            item.kind == TestItemKind::Gateable && tok.end <= item.gated.1
        }
    }

    /// Every line with its 1-based number.
    pub(crate) fn lines(&self) -> impl Iterator<Item = (u32, &str)> {
        (1..).zip(self.text.lines())
    }

    /// The text of line `line` (1-based), if it exists.
    pub(crate) fn line(&self, line: u32) -> Option<&str> {
        let range = self.index.range(line, self.text.len())?;
        Some(self.text[range].trim_end_matches(['\n', '\r']))
    }

    /// The identifier at token `at`, if it is one.
    pub(crate) fn ident_at(&self, at: usize) -> Option<&str> {
        let tok = self.tokens.get(at)?;
        (tok.kind == TokKind::Ident).then(|| &self.text[tok.start..tok.end])
    }

    /// The punctuation character at token `at`, if it is one.
    pub(crate) fn punct_at(&self, at: usize) -> Option<char> {
        match self.tokens.get(at)?.kind {
            TokKind::Punct { ch, .. } => Some(ch),
            _ => None,
        }
    }

    /// Whether tokens `at..` are the call `<name>!(`, `<name>![` or `<name>!{`.
    pub(crate) fn is_macro_call(&self, at: usize, name: &str) -> bool {
        self.ident_at(at) == Some(name)
            && self.punct_at(at + 1) == Some('!')
            && matches!(
                self.tokens.get(at + 2).map(|t| t.kind),
                Some(TokKind::Open(_))
            )
    }

    /// Every `concat!(…)` outside test code: its line and the string its
    /// literals build (nested `concat!`s included, and each reported too).
    pub(crate) fn concats(&self) -> Vec<(u32, String)> {
        let toks = &self.tokens.toks;
        (0..toks.len())
            .filter(|&at| self.is_macro_call(at, "concat") && !self.is_test_line(toks[at].line))
            .map(|at| {
                let end = self.tokens.skip_group(at + 2);
                let joined: String = toks[at + 2..end]
                    .iter()
                    .filter_map(|tok| self.tokens.literal(tok))
                    .map(|literal| literal.value.as_str())
                    .collect();
                (toks[at].line, joined)
            })
            .collect()
    }

    /// The string literals outside test code: line and value.
    pub(crate) fn strings(&self) -> impl Iterator<Item = (u32, &str)> {
        self.tokens
            .literals
            .iter()
            .filter(|l| l.kind == LitKind::Str && !self.is_test_line(l.line))
            .map(|l| (l.line, l.value.as_str()))
    }

    /// The source text of byte range `start..end`.
    pub(crate) fn slice(&self, start: usize, end: usize) -> &str {
        &self.text[start..end]
    }

    /// The token ranges between the top-level commas of `range` (the
    /// arguments of an attribute or macro group, nested groups whole); never
    /// empty: without a comma, `range` itself.
    pub(crate) fn split_top_level(&self, range: Range<usize>) -> Vec<Range<usize>> {
        let mut parts = Vec::new();
        let (mut depth, mut from) = (0_usize, range.start);
        for at in range.clone() {
            match self.tokens.toks[at].kind {
                TokKind::Open(_) => depth += 1,
                TokKind::Close(_) => depth -= 1,
                TokKind::Punct { ch: ',', .. } if depth == 0 => {
                    parts.push(from..at);
                    from = at + 1;
                }
                _ => {}
            }
        }
        parts.push(from..range.end);
        parts
    }
}

/// `text` with a leading `#!` shebang line blanked (byte offsets kept); the
/// lexer reads it as an attribute otherwise. `#![` is an inner attribute.
fn without_shebang(text: &str) -> std::borrow::Cow<'_, str> {
    if text.starts_with("#!") && !text.starts_with("#![") {
        let end = text.find('\n').unwrap_or(text.len());
        let mut blanked = " ".repeat(end);
        blanked.push_str(&text[end..]);
        blanked.into()
    } else {
        text.into()
    }
}
