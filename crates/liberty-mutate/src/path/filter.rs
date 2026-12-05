//! The filter half of the path grammar: `[name == "x"]`, `[a.b > 1]`,
//! `[@ != false]`, `[name?]`.

use crate::error::Error;
use crate::path::ast::{Comparator, Constraint, ConstraintTarget, Expr, Literal, Test};
use crate::path::parser::Parser;
use crate::path::token::{Quote, SymbolClass, TokenKind};

impl Parser<'_> {
    fn literal(&mut self) -> Option<Literal> {
        let token = self.eat(|k| {
            matches!(
                k,
                TokenKind::Quoted {
                    quote: Quote::Double,
                    ..
                } | TokenKind::Number { .. }
                    | TokenKind::Symbol {
                        class: SymbolClass::Boolean,
                        ..
                    }
            )
        })?;
        match token {
            TokenKind::Quoted { value, .. } => Some(Literal::String(value.unwrap_or_default())),
            TokenKind::Number { value, .. } => Some(Literal::Number(value)),
            TokenKind::Symbol { symbol, .. } => Some(Literal::Boolean(symbol == "true")),
            TokenKind::Identifier(_) => None,
        }
    }

    /// The left-hand side of a filter: a name or a dotted chain of names.
    fn attribute_path(&mut self) -> Result<Option<ConstraintTarget>, Error> {
        let Some(first) = self.attribute() else {
            return Ok(None);
        };
        let mut names = vec![first];
        while self.eat_symbol(".") {
            match self.attribute() {
                Some(name) => names.push(name),
                None => return Err(self.error("expected attribute name following '.'")),
            }
        }
        Ok(Some(if names.len() == 1 {
            ConstraintTarget::Attribute(names.remove(0))
        } else {
            ConstraintTarget::Path(names)
        }))
    }

    /// A filter, or `None` (the position restored) when the tokens here do
    /// not start one.
    pub(super) fn filter_expression(&mut self) -> Result<Option<Expr>, Error> {
        let start = self.pos;
        let lhs = match self.attribute_path()? {
            Some(lhs) => lhs,
            None if self.alias() => ConstraintTarget::SelfRef,
            None => return Ok(None),
        };
        if self.eat_symbol("?") {
            return Ok(Some(Expr::Constraint(Constraint {
                lhs,
                test: Test::Exists,
            })));
        }
        let comparator = self
            .eat(|k| {
                matches!(
                    k,
                    TokenKind::Symbol {
                        class: SymbolClass::Comparator,
                        ..
                    }
                )
            })
            .and_then(|k| match k {
                TokenKind::Symbol { symbol, .. } => Comparator::from_symbol(symbol),
                TokenKind::Identifier(_) | TokenKind::Number { .. } | TokenKind::Quoted { .. } => {
                    None
                }
            });
        let Some(comparator) = comparator else {
            self.pos = start;
            return Ok(None);
        };
        let Some(rhs) = self.literal() else {
            let message = format!(
                "operator {} needs a literal value at the right hand side",
                comparator.symbol()
            );
            return Err(self.error(&message));
        };
        Ok(Some(Expr::Constraint(Constraint {
            lhs,
            test: Test::Compare(comparator, rhs),
        })))
    }
}
