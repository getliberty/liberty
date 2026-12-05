//! Parses tokens into a [`Path`], following `@sanity/mutator`'s grammar
//! (including its leniency: tokens after a complete path are ignored).

use std::str::FromStr;

use liberty_value::Str;

use crate::context::LIMITS;
use crate::error::{Error, Span};
use crate::path::ast::{Expr, Path, Range};
use crate::path::lexer::tokenize;
use crate::path::token::{Quote, Token, TokenKind};

impl Path {
    /// Parses a mutator path. As in `@sanity/mutator`, input after a
    /// complete path is ignored; [`Path::trailing`] says where it starts.
    pub fn parse(source: &str) -> Result<Self, Error> {
        let tokens = tokenize(source)?;
        let mut parser = Parser {
            source,
            tokens,
            pos: 0,
            depth: 0,
        };
        match parser.path()? {
            Some(expr) => Ok(Self {
                source: Str::from(source),
                expr,
                trailing: parser.peek().map(|token| token.span),
            }),
            None => Err(parser.error("expected a path")),
        }
    }
}

impl FromStr for Path {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        Self::parse(s)
    }
}

pub(super) struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    pub(super) pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    pub(super) fn error(&self, message: &str) -> Error {
        let span = self.peek().map_or_else(
            || Span::new(self.source.len(), self.source.len()),
            |token| token.span,
        );
        Error::PathSyntax {
            path: self.source.to_owned(),
            span,
            message: message.to_owned(),
        }
    }

    pub(super) fn eat_symbol(&mut self, symbol: &str) -> bool {
        let found = self.peek().is_some_and(|t| t.is_symbol(symbol));
        if found {
            self.pos += 1;
        }
        found
    }

    pub(super) fn eat(&mut self, accept: impl Fn(&TokenKind) -> bool) -> Option<TokenKind> {
        let token = self.peek().filter(|t| accept(&t.kind))?.kind.clone();
        self.pos += 1;
        Some(token)
    }

    pub(super) fn attribute(&mut self) -> Option<Str> {
        match self.eat(|k| {
            matches!(
                k,
                TokenKind::Identifier(_)
                    | TokenKind::Quoted {
                        quote: Quote::Single,
                        ..
                    }
            )
        })? {
            TokenKind::Identifier(name) => Some(name),
            TokenKind::Quoted { value, .. } => Some(value.unwrap_or_default()),
            TokenKind::Number { .. } | TokenKind::Symbol { .. } => None,
        }
    }

    pub(super) fn alias(&mut self) -> bool {
        self.eat_symbol("@") || self.eat_symbol("$")
    }

    fn number(&mut self) -> Option<f64> {
        match self.eat(|k| matches!(k, TokenKind::Number { .. }))? {
            TokenKind::Number { value, .. } => Some(value),
            TokenKind::Identifier(_) | TokenKind::Quoted { .. } | TokenKind::Symbol { .. } => None,
        }
    }

    fn slice_selector(&mut self) -> Option<Expr> {
        let start = self.pos;
        let range_start = self.number();
        if !self.eat_symbol(":") {
            if range_start.is_none() {
                self.pos = start;
            }
            return range_start.map(Expr::Index);
        }
        let end = self.number();
        let step = if self.eat_symbol(":") {
            self.number()
        } else {
            None
        };
        if range_start.is_none() && end.is_none() {
            self.pos = start;
            return None;
        }
        Some(Expr::Range(Range {
            start: range_start,
            end,
            step,
        }))
    }

    fn value_reference(&mut self) -> Option<Expr> {
        match self.attribute() {
            Some(name) => Some(Expr::Attribute(name)),
            None => self.slice_selector(),
        }
    }

    fn union_term(&mut self) -> Result<Option<Expr>, Error> {
        if let Some(expr) = self.filter_expression()? {
            return Ok(Some(expr));
        }
        if let Some(expr) = self.path()? {
            return Ok(Some(expr));
        }
        Ok(self.value_reference())
    }

    fn union(&mut self) -> Result<Option<Expr>, Error> {
        if !self.eat_symbol("[") {
            return Ok(None);
        }
        let mut terms = Vec::new();
        let mut term = self.union_term()?;
        while let Some(expr) = term {
            terms.push(expr);
            if self.eat_symbol("]") {
                break;
            }
            if !self.eat_symbol(",") {
                return Err(self.error("expected ]"));
            }
            term = self.union_term()?;
            if term.is_none() {
                return Err(self.error("expected expression following ','"));
            }
        }
        Ok(Some(Expr::Union(terms)))
    }

    fn recursive(&mut self) -> Result<Option<Expr>, Error> {
        if !self.eat_symbol("..") {
            return Ok(None);
        }
        match self.path()? {
            Some(term) => Ok(Some(Expr::Recursive(Box::new(term)))),
            None => Err(self.error("expected path following '..'")),
        }
    }

    fn step(&mut self) -> Result<Option<Expr>, Error> {
        if let Some(name) = self.attribute() {
            return Ok(Some(Expr::Attribute(name)));
        }
        if let Some(union) = self.union()? {
            return Ok(Some(union));
        }
        self.recursive()
    }

    fn path(&mut self) -> Result<Option<Expr>, Error> {
        if self.depth >= LIMITS.max_path_depth {
            return Err(self.error("path nests too deeply"));
        }
        self.depth += 1;
        let path = self.path_steps();
        self.depth -= 1;
        path
    }

    fn path_steps(&mut self) -> Result<Option<Expr>, Error> {
        let Some(first) = self.step()? else {
            return Ok(None);
        };
        if self.peek().is_none() {
            return Ok(Some(first));
        }
        let mut nodes = vec![first];
        while self.peek().is_some() {
            if self.eat_symbol(".") {
                match self.attribute() {
                    Some(name) => nodes.push(Expr::Attribute(name)),
                    None => return Err(self.error("expected attribute name following '.'")),
                }
            } else if self.peek().is_some_and(|t| t.is_symbol("[")) {
                match self.union()? {
                    Some(union) => nodes.push(union),
                    None => return Err(self.error("expected union following '['")),
                }
            } else {
                if let Some(recursive) = self.recursive()? {
                    nodes.push(recursive);
                }
                break;
            }
        }
        Ok(Some(if nodes.len() == 1 {
            nodes.remove(0)
        } else {
            Expr::Path(nodes)
        }))
    }
}
