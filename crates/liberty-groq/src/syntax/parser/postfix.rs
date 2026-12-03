//! Traversals: `.name`, `.(selector)`, `->`, `[]`, `[e]`, `[a..b]`, `{..}`, `|{..}`.

use super::cursor::{PResult, Parser, operand};
use crate::syntax::ast::{ArrayElement, Expr, ExprKind, Ident, Range};
use crate::syntax::error::{ErrorKind, SyntaxError};
use crate::syntax::token::Token;

impl Parser<'_> {
    /// Whether the cursor starts a traversal. Traversals bind tighter than
    /// every operator, so the Pratt loop tries them first.
    pub(super) fn at_traversal(&self) -> bool {
        match self.peek() {
            Some(Token::Dot | Token::Arrow | Token::LBracket | Token::LBrace) => true,
            Some(Token::Pipe) => self.peek_nth(1) == Some(&Token::LBrace),
            _ => false,
        }
    }

    /// Applies the traversal at the cursor to `base`.
    pub(super) fn traversal(&mut self, base: Expr) -> PResult<Expr> {
        let start = base.span;
        let (kind, end) = match self.peek() {
            Some(Token::Dot) => {
                self.bump();
                if self.legacy() && self.at(&Token::LBracket) {
                    return self.condition(base);
                }
                if self.at(&Token::LParen) {
                    let selector = Box::new(self.group_or_tuple()?);
                    let end = selector.span;
                    let base = operand(base)?;
                    (ExprKind::Nested { base, selector }, end)
                } else {
                    let (name, span) = self.ident("an attribute name after `.`")?;
                    let name = Ident::new(name, span);
                    (
                        ExprKind::Attr {
                            base: operand(base)?,
                            name,
                        },
                        span,
                    )
                }
            }
            Some(Token::Arrow) => {
                let mut end = self.bump();
                let attr = match self.peek() {
                    Some(&Token::Ident(name)) => {
                        end = self.bump();
                        Some(Ident::new(name, end))
                    }
                    _ => None,
                };
                (
                    ExprKind::Deref {
                        base: operand(base)?,
                        attr,
                    },
                    end,
                )
            }
            Some(Token::LBracket) => return self.bracket(base),
            Some(Token::Pipe) => {
                self.bump();
                return self.projection(base);
            }
            _ => return self.projection(base),
        };
        Ok(Expr::new(kind, start.to(end)))
    }

    /// `[]`, `[e]`, `[lo..hi]` or `[lo...hi]`.
    fn bracket(&mut self, base: Expr) -> PResult<Expr> {
        let start = base.span;
        let open = self.bump();
        let base = operand(base)?;
        if let Some(end) = self.eat(&Token::RBracket) {
            return Ok(Expr::new(ExprKind::ArrayTraversal(base), start.to(end)));
        }
        let index = self.plain_expr()?;
        let inclusive = match self.peek() {
            Some(Token::DotDot) => true,
            Some(Token::DotDotDot) => false,
            _ => {
                let end = self.expect_closing_bracket(open.start, "`]`, `..` or `...`")?;
                let index = Box::new(index);
                return Ok(Expr::new(ExprKind::Bracket { base, index }, start.to(end)));
            }
        };
        self.bump();
        let hi = self.plain_expr()?;
        let end = self.expect_closing_bracket(open.start, "`]` after slice")?;
        let range = Range {
            lo: Box::new(index),
            hi: Box::new(hi),
            inclusive,
        };
        Ok(Expr::new(ExprKind::Slice { base, range }, start.to(end)))
    }

    fn expect_closing_bracket(
        &mut self,
        open: u32,
        expected: &'static str,
    ) -> PResult<crate::syntax::span::Span> {
        self.eat(&Token::RBracket).ok_or_else(|| {
            if self.is_at_end() {
                SyntaxError::new(ErrorKind::UnclosedBracket { open, expected }, self.span())
            } else {
                self.expected(expected)
            }
        })
    }

    /// Legacy `base.[cond]`: `base` when `cond` holds with `@` bound to
    /// `base`, else null.
    /// It is written as the filter it is: `[base][cond][0]`. The cursor is
    /// on the `[`.
    fn condition(&mut self, base: Expr) -> PResult<Expr> {
        let start = base.span;
        self.bump();
        let cond = self.plain_expr()?;
        let end = self.expect(&Token::RBracket, "`]` after a condition")?;
        let span = start.to(end);
        let element = ArrayElement {
            span: base.span,
            value: base,
            splat: false,
        };
        let single = Expr::new(ExprKind::Array(vec![element]), start);
        let filtered = ExprKind::Bracket {
            base: Box::new(single),
            index: Box::new(cond),
        };
        let first = ExprKind::Bracket {
            base: Box::new(Expr::new(filtered, span)),
            index: Box::new(Expr::new(ExprKind::Number(0.0), end)),
        };
        Ok(Expr::new(first, span))
    }

    /// `{..}` applied to `base`; the cursor is on the `{`.
    fn projection(&mut self, base: Expr) -> PResult<Expr> {
        let start = base.span;
        let (entries, end) = self.object_body()?;
        let base = operand(base)?;
        Ok(Expr::new(
            ExprKind::Projection { base, entries },
            start.to(end),
        ))
    }
}
