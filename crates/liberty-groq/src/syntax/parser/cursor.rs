//! The parser state: a cursor over the token stream plus error helpers.

use liberty_core::GroqGrammar;

use crate::GroqVersion;
use crate::syntax::ast::{Expr, ExprKind};
use crate::syntax::error::{ErrorKind, SyntaxError};
use crate::syntax::span::Span;
use crate::syntax::token::Token;

pub(super) type PResult<T> = Result<T, SyntaxError>;

pub(super) struct Parser<'src> {
    tokens: Vec<(Token<'src>, Span)>,
    pos: usize,
    /// Byte length of the query, for "end of query" spans.
    end: u32,
    /// Current recursion depth, at most [`GroqGrammar::MAX_PARSE_DEPTH`].
    depth: u32,
    /// Upper bound on the height of the subtree being built, at most [`GroqGrammar::MAX_TREE_HEIGHT`].
    height: u32,
    /// The dialect being parsed: legacy GROQ (`0.1`) accepts a few more
    /// forms.
    pub(super) version: GroqVersion,
}

impl<'src> Parser<'src> {
    pub(super) fn new(tokens: Vec<(Token<'src>, Span)>, end: u32, version: GroqVersion) -> Self {
        Self {
            tokens,
            pos: 0,
            end,
            depth: 0,
            height: 0,
            version,
        }
    }

    /// Whether legacy GROQ is being parsed.
    pub(super) fn legacy(&self) -> bool {
        self.version == GroqVersion::Legacy
    }

    pub(super) fn peek(&self) -> Option<&Token<'src>> {
        self.peek_nth(0)
    }

    pub(super) fn peek_nth(&self, n: usize) -> Option<&Token<'src>> {
        self.tokens.get(self.pos + n).map(|(token, _)| token)
    }

    /// Span of the current token, or the empty span at the end of the query.
    pub(super) fn span(&self) -> Span {
        self.span_nth(0)
    }

    pub(super) fn span_nth(&self, n: usize) -> Span {
        self.tokens
            .get(self.pos + n)
            .map_or(Span::empty(self.end), |&(_, span)| span)
    }

    pub(super) fn at(&self, token: &Token<'_>) -> bool {
        self.peek() == Some(token)
    }

    /// Whether the token after the current one starts exactly where it ends.
    pub(super) fn next_is_adjacent(&self) -> bool {
        self.tokens.get(self.pos + 1).is_some() && self.span().end == self.span_nth(1).start
    }

    /// Consumes the current token and returns its span.
    pub(super) fn bump(&mut self) -> Span {
        let span = self.span();
        self.pos = (self.pos + 1).min(self.tokens.len());
        span
    }

    /// Consumes `token` if it is next.
    pub(super) fn eat(&mut self, token: &Token<'_>) -> Option<Span> {
        self.at(token).then(|| self.bump())
    }

    /// Consumes `token` or fails with "expected `expected`".
    pub(super) fn expect(&mut self, token: &Token<'_>, expected: &'static str) -> PResult<Span> {
        self.eat(token).ok_or_else(|| self.expected(expected))
    }

    /// Consumes an identifier and returns its text and span.
    pub(super) fn ident(&mut self, expected: &'static str) -> PResult<(&'src str, Span)> {
        match self.peek() {
            Some(&Token::Ident(name)) => Ok((name, self.bump())),
            _ => Err(self.expected(expected)),
        }
    }

    pub(super) fn is_at_end(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    /// "expected `expected`, found <current token>".
    pub(super) fn expected(&self, expected: &'static str) -> SyntaxError {
        let found = self.peek().map_or("end of query", Token::describe);
        SyntaxError::new(ErrorKind::Expected { expected, found }, self.span())
    }

    /// Runs `f` one recursion level deeper, failing past [`GroqGrammar::MAX_PARSE_DEPTH`] or
    /// [`GroqGrammar::MAX_TREE_HEIGHT`].
    pub(super) fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        if self.depth >= GroqGrammar::MAX_PARSE_DEPTH {
            return Err(SyntaxError::new(
                ErrorKind::TooDeep(GroqGrammar::MAX_PARSE_DEPTH),
                self.span(),
            ));
        }
        self.depth += 1;
        let mut grown = 0;
        let result = self.grow(&mut grown).and_then(|()| f(self));
        self.shrink(grown);
        self.depth -= 1;
        result
    }

    /// Accounts for one more level of tree height built in a loop (operator
    /// and traversal chains); undo with [`Self::shrink`] when the loop's
    /// frame returns.
    pub(super) fn grow(&mut self, levels: &mut u32) -> PResult<()> {
        if self.height >= GroqGrammar::MAX_TREE_HEIGHT {
            return Err(SyntaxError::new(
                ErrorKind::TooDeep(GroqGrammar::MAX_TREE_HEIGHT),
                self.span(),
            ));
        }
        self.height += 1;
        *levels += 1;
        Ok(())
    }

    pub(super) fn shrink(&mut self, levels: u32) {
        self.height -= levels;
    }
}

/// Rejects `=>` pairs and `asc`/`desc` where a plain value is required.
pub(super) fn plain(expr: Expr) -> PResult<Expr> {
    match &expr.kind {
        ExprKind::Pair { .. } => Err(SyntaxError::new(ErrorKind::MisplacedPair, expr.span)),
        ExprKind::Order { dir, .. } => Err(SyntaxError::new(
            ErrorKind::MisplacedOrder(dir.as_str()),
            expr.span,
        )),
        _ => Ok(expr),
    }
}

/// [`plain`], boxed for use as an operand.
pub(super) fn operand(expr: Expr) -> PResult<Box<Expr>> {
    plain(expr).map(Box::new)
}
