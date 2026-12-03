//! Object literals and projection bodies.

use super::cursor::{PResult, Parser, plain};
use crate::syntax::ast::{EntryKind, Expr, ExprKind, ObjectEntry};
use crate::syntax::error::{ErrorKind, SyntaxError};
use crate::syntax::span::Span;
use crate::syntax::token::Token;

impl Parser<'_> {
    /// An object literal `{..}`.
    pub(super) fn object(&mut self) -> PResult<Expr> {
        let start = self.span();
        let (entries, end) = self.object_body()?;
        Ok(Expr::new(ExprKind::Object(entries), start.to(end)))
    }

    /// `{ entry, entry, .. }`, trailing comma allowed; the cursor is on `{`.
    /// Returns the entries and the span of the closing `}`.
    pub(super) fn object_body(&mut self) -> PResult<(Vec<ObjectEntry>, Span)> {
        let open = self.bump();
        let mut entries = Vec::new();
        while !self.at(&Token::RBrace) && !self.is_at_end() {
            entries.push(self.entry()?);
            if self.eat(&Token::Comma).is_none() {
                break;
            }
        }
        let end = self.eat(&Token::RBrace).ok_or_else(|| {
            if self.is_at_end() {
                SyntaxError::new(ErrorKind::UnclosedObject { open: open.start }, self.span())
            } else {
                self.expected("`,` or `}` in object")
            }
        })?;
        Ok((entries, end))
    }

    /// `...`, `...e`, `"key": value`, `cond => value`, or an implicit-key `e`.
    fn entry(&mut self) -> PResult<ObjectEntry> {
        if let Some(dots) = self.eat(&Token::DotDotDot) {
            if matches!(self.peek(), Some(Token::RBrace | Token::Comma)) {
                return Ok(ObjectEntry {
                    kind: EntryKind::Splat(None),
                    span: dots,
                });
            }
            let value = self.plain_expr()?;
            let span = dots.to(value.span);
            return Ok(ObjectEntry {
                kind: EntryKind::Splat(Some(value)),
                span,
            });
        }
        let expr = self.expr(0)?;
        let start = expr.span;
        let (kind, span) = match expr.kind {
            ExprKind::Str(key) if self.at(&Token::Colon) => {
                self.bump();
                let value = self.plain_expr()?;
                let span = start.to(value.span);
                let key_span = start;
                (
                    EntryKind::Keyed {
                        key,
                        key_span,
                        value,
                    },
                    span,
                )
            }
            ExprKind::Pair { cond, value } => {
                let (cond, value) = (*cond, *value);
                (EntryKind::ConditionalSplat { cond, value }, start)
            }
            kind => (EntryKind::Implicit(plain(Expr::new(kind, start))?), start),
        };
        Ok(ObjectEntry { kind, span })
    }
}
