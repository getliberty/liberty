//! The Pratt loop: traversals, infix and postfix operators.

use super::cursor::{PResult, Parser, operand, plain};
use super::precedence::{self, Infix, InfixKind, PRIMARY};
use crate::syntax::ast::{BinaryOp, Expr, ExprKind, Range};
use crate::syntax::error::{ErrorKind, SyntaxError};
use crate::syntax::token::Token;

impl Parser<'_> {
    /// Parses an expression whose operators all bind at least as tightly as
    /// `level` (0 parses everything).
    pub(super) fn expr(&mut self, level: u8) -> PResult<Expr> {
        self.nested(|p| {
            let mut grown = 0;
            let result = p.expr_inner(level, &mut grown);
            p.shrink(grown);
            result
        })
    }

    /// [`Self::expr`] at level 0, rejecting pairs and `asc`/`desc`. Legacy
    /// GROQ accepts a pair anywhere: it is a value (`1 => 2` is `[1, 2]`).
    pub(super) fn plain_expr(&mut self) -> PResult<Expr> {
        let expr = self.expr(0)?;
        match expr.kind {
            ExprKind::Pair { .. } if self.legacy() => Ok(expr),
            _ => plain(expr),
        }
    }

    fn expr_inner(&mut self, level: u8, grown: &mut u32) -> PResult<Expr> {
        let mut lhs = self.prefix()?;
        let mut lhs_level = PRIMARY;
        loop {
            if self.at_traversal() {
                self.grow(grown)?;
                lhs = self.traversal(lhs)?;
                continue;
            }
            let Some(op) = self.peek().and_then(precedence::infix) else {
                break;
            };
            if level > op.prec {
                break;
            }
            if !op.accepts_lhs(lhs_level) {
                if op.assoc == precedence::Assoc::Non && lhs_level == op.prec {
                    return Err(SyntaxError::new(
                        ErrorKind::NonAssociative(op.symbol()),
                        self.span(),
                    ));
                }
                break;
            }
            self.grow(grown)?;
            lhs = self.infix(lhs, op)?;
            lhs_level = op.prec;
        }
        Ok(lhs)
    }

    /// Applies the infix or postfix operator at the cursor to `lhs`.
    fn infix(&mut self, lhs: Expr, op: Infix) -> PResult<Expr> {
        let op_span = self.bump();
        let start = lhs.span;
        match op.kind {
            InfixKind::Binary(bin) => {
                let rhs = self.expr(op.rhs_level())?;
                let span = start.to(rhs.span);
                let (lhs, rhs) = (operand(lhs)?, operand(rhs)?);
                Ok(Expr::new(ExprKind::Binary { op: bin, lhs, rhs }, span))
            }
            InfixKind::Pair => {
                let value = self.expr(op.rhs_level())?;
                let span = start.to(value.span);
                let value = match value.kind {
                    // Legacy `a => b => c`: lowering folds it to the left.
                    ExprKind::Pair { .. } if self.legacy() => Box::new(value),
                    _ => operand(value)?,
                };
                let (cond, value) = (operand(lhs)?, value);
                Ok(Expr::new(ExprKind::Pair { cond, value }, span))
            }
            InfixKind::Order(dir) => {
                let base = operand(lhs)?;
                Ok(Expr::new(ExprKind::Order { dir, base }, start.to(op_span)))
            }
            InfixKind::Pipe => {
                let (name, name_span) = self.ident("a pipe function name after `|`")?;
                let call = self.call(name, name_span, true)?;
                let span = start.to(call.span);
                let base = operand(lhs)?;
                Ok(Expr::new(ExprKind::PipeCall { base, call }, span))
            }
            InfixKind::In => self.in_rhs(lhs, op),
        }
    }

    /// The right-hand side of `in`: a value, or a range `lo..hi` / `lo...hi`,
    /// optionally wrapped in parentheses.
    fn in_rhs(&mut self, lhs: Expr, op: Infix) -> PResult<Expr> {
        let grouped = self.eat(&Token::LParen).is_some();
        let rhs = self.expr(op.rhs_level())?;
        let inclusive = match self.peek() {
            Some(Token::DotDot) => Some(true),
            Some(Token::DotDotDot) => Some(false),
            _ => None,
        };
        let (kind, mut span) = if let Some(inclusive) = inclusive {
            self.bump();
            let hi = self.expr(op.rhs_level())?;
            let span = lhs.span.to(hi.span);
            let range = Range {
                lo: operand(rhs)?,
                hi: operand(hi)?,
                inclusive,
            };
            let base = operand(lhs)?;
            (ExprKind::InRange { base, range }, span)
        } else {
            let span = lhs.span.to(rhs.span);
            let (lhs, rhs) = (operand(lhs)?, operand(rhs)?);
            let op = BinaryOp::In;
            (ExprKind::Binary { op, lhs, rhs }, span)
        };
        if grouped {
            span = span.to(self.expect(&Token::RParen, "`)` after `in (..`")?);
        }
        Ok(Expr::new(kind, span))
    }
}
