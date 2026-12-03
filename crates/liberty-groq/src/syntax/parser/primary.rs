//! Prefix positions: literals, atoms, groups, arrays and unary operators.

use super::cursor::{PResult, Parser, operand};
use super::precedence::{NEG, NOT, POS};
use crate::syntax::ast::{ArrayElement, Expr, ExprKind, FuncCall, Ident, UnaryOp};
use crate::syntax::token::Token;

impl Parser<'_> {
    /// Parses the expression that starts at the cursor, up to its first
    /// traversal or infix operator.
    pub(super) fn prefix(&mut self) -> PResult<Expr> {
        let span = self.span();
        let kind = match self.peek() {
            Some(Token::Plus) => return self.unary(UnaryOp::Pos, POS),
            Some(Token::Minus) => return self.unary(UnaryOp::Neg, NEG),
            Some(Token::Bang) => return self.unary(UnaryOp::Not, NOT),
            Some(Token::LParen) => return self.group_or_tuple(),
            Some(Token::LBrace) => return self.object(),
            Some(Token::LBracket) => return self.array(),
            Some(Token::Caret) => return Ok(self.parent()),
            Some(&Token::Ident(name)) => return self.ident_expr(name),
            Some(Token::Str(value)) => ExprKind::Str(value.as_ref().into()),
            Some(&(Token::Int(n) | Token::Float(n))) => ExprKind::Number(n),
            Some(Token::Param(name)) => ExprKind::Param((*name).into()),
            Some(Token::At) => ExprKind::This,
            Some(Token::Star) => ExprKind::Everything,
            _ => return Err(self.expected("an expression")),
        };
        self.bump();
        Ok(Expr::new(kind, span))
    }

    fn unary(&mut self, op: UnaryOp, level: u8) -> PResult<Expr> {
        let start = self.bump();
        let operand = operand(self.expr(level)?)?;
        let span = start.to(operand.span);
        Ok(Expr::new(ExprKind::Unary { op, operand }, span))
    }

    /// `(e)` or `(a, b, ..)`.
    pub(super) fn group_or_tuple(&mut self) -> PResult<Expr> {
        let start = self.bump();
        let first = self.plain_expr()?;
        if self.eat(&Token::Comma).is_none() {
            let end = self.expect(&Token::RParen, "`)` or `,`")?;
            return Ok(Expr::new(ExprKind::Group(Box::new(first)), start.to(end)));
        }
        let mut members = vec![first];
        loop {
            members.push(self.plain_expr()?);
            if self.eat(&Token::Comma).is_none() {
                break;
            }
        }
        let end = self.expect(&Token::RParen, "`)` or `,` in tuple")?;
        Ok(Expr::new(ExprKind::Tuple(members), start.to(end)))
    }

    /// `[a, ...b,]`.
    fn array(&mut self) -> PResult<Expr> {
        let start = self.bump();
        let mut elements = Vec::new();
        while !self.at(&Token::RBracket) {
            let splat = self.eat(&Token::DotDotDot);
            let value = self.plain_expr()?;
            let span = splat.map_or(value.span, |s| s.to(value.span));
            elements.push(ArrayElement {
                value,
                splat: splat.is_some(),
                span,
            });
            if self.eat(&Token::Comma).is_none() {
                break;
            }
        }
        let end = self.expect(&Token::RBracket, "`,` or `]` in array")?;
        Ok(Expr::new(ExprKind::Array(elements), start.to(end)))
    }

    /// Legacy `name "text"`: a call with one string argument; the cursor is
    /// on `name`, followed by the string.
    fn bare_call(&mut self, name: &str) -> Expr {
        let name_span = self.bump();
        let arg_span = self.span();
        let arg = match self.peek() {
            Some(Token::Str(value)) => ExprKind::Str(value.as_ref().into()),
            _ => ExprKind::Null,
        };
        self.bump();
        let span = name_span.to(arg_span);
        let call = FuncCall {
            namespace: None,
            name: Ident::new(name, name_span),
            args: vec![Expr::new(arg, arg_span)],
            span,
        };
        Expr::new(ExprKind::Call(call), span)
    }

    /// `^`, `^.^`, `^.^.^`, …: the dots and carets must be adjacent.
    fn parent(&mut self) -> Expr {
        let mut span = self.bump();
        let mut levels = 1;
        while self.at(&Token::Dot)
            && self.peek_nth(1) == Some(&Token::Caret)
            && self.span().start == span.end
            && self.span_nth(1).start == self.span().end
        {
            self.bump();
            span = span.to(self.bump());
            levels += 1;
        }
        Expr::new(ExprKind::Parent(levels), span)
    }

    /// An identifier in prefix position: a function call when immediately
    /// followed by `(` or `::`, else a keyword literal or an attribute of `@`.
    ///
    /// Legacy GROQ also calls with a space before `(` (`length ("abc")`) and
    /// with a single string argument and no parentheses (`length "abc"`).
    fn ident_expr(&mut self, name: &str) -> PResult<Expr> {
        let span = self.span();
        let calls = matches!(self.peek_nth(1), Some(Token::LParen | Token::ColonColon));
        if self.legacy() && matches!(self.peek_nth(1), Some(Token::Str(_))) {
            return Ok(self.bare_call(name));
        }
        if calls && (self.next_is_adjacent() || self.legacy()) {
            self.bump();
            let call = self.call(name, span, false)?;
            let span = call.span;
            return Ok(Expr::new(ExprKind::Call(call), span));
        }
        self.bump();
        let kind = match name {
            "null" => ExprKind::Null,
            "true" => ExprKind::Bool(true),
            "false" => ExprKind::Bool(false),
            _ => ExprKind::ThisAttr(name.into()),
        };
        Ok(Expr::new(kind, span))
    }
}
