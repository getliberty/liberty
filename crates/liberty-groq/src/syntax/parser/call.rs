//! Function calls: `name(args)`, `ns::name(args)`, and pipe calls.

use super::cursor::{PResult, Parser, plain};
use crate::syntax::ast::{Expr, ExprKind, FuncCall, Ident};
use crate::syntax::error::{ErrorKind, SyntaxError};
use crate::syntax::span::Span;
use crate::syntax::token::Token;

impl Parser<'_> {
    /// Parses a call whose first identifier (`name`, or the namespace) was
    /// just consumed; the cursor is on the adjacent `(` or `::`.
    ///
    /// Arguments may be `cond => value` pairs (for `select()`); in a pipe call
    /// they may also be `e asc` / `e desc` (for `order()`). Which function
    /// accepts what is checked when names are resolved.
    pub(super) fn call(&mut self, first: &str, first_span: Span, pipe: bool) -> PResult<FuncCall> {
        let opens = matches!(self.peek(), Some(Token::LParen | Token::ColonColon));
        let adjacent = self.span().start == first_span.end || self.legacy();
        if !opens || !adjacent {
            return Err(self.expected("`(` or `::` directly after the function name"));
        }
        let first = Ident::new(first, first_span);
        let (namespace, name) = if self.eat(&Token::ColonColon).is_some() {
            let (name, span) = self.ident("a function name after `::`")?;
            (Some(first), Ident::new(name, span))
        } else {
            (None, first)
        };
        let expected = if pipe {
            "`(` after the pipe function name"
        } else {
            "`(` after the function name"
        };
        if !self.at(&Token::LParen) {
            return Err(self.expected(expected));
        }
        self.bump();
        let mut args = Vec::new();
        while !self.at(&Token::RParen) {
            args.push(self.argument(pipe)?);
            if self.eat(&Token::Comma).is_none() {
                break;
            }
        }
        let end = self.expect(&Token::RParen, "`,` or `)` after function argument")?;
        let start = namespace.as_ref().map_or(name.span, |ns| ns.span);
        Ok(FuncCall {
            namespace,
            name,
            args,
            span: start.to(end),
        })
    }

    fn argument(&mut self, pipe: bool) -> PResult<Expr> {
        let arg = self.expr(0)?;
        match &arg.kind {
            ExprKind::Order { dir, .. } if !pipe => Err(SyntaxError::new(
                ErrorKind::MisplacedOrder(dir.as_str()),
                arg.span,
            )),
            ExprKind::Pair { .. } | ExprKind::Order { .. } => Ok(arg),
            _ => plain(arg),
        }
    }
}
