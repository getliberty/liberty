//! Binding powers and associativity (GROQ spec §10, groq-js `rawParser.js`).
//!
//! An infix operator of precedence `p` applies while parsing at minimum level
//! `level` when `level <= p` and the left-hand side, built at precedence
//! `lhs`, allows it: left-associative operators need `lhs >= p`, right- and
//! non-associative ones `lhs > p`.

use crate::semantics::Direction;
use crate::syntax::ast::BinaryOp;
use crate::syntax::token::Token;

pub(super) const PAIR: u8 = 1;
pub(super) const OR: u8 = 2;
pub(super) const AND: u8 = 3;
pub(super) const COMPARE: u8 = 4;
pub(super) const ORDER: u8 = 4;
pub(super) const ADD: u8 = 6;
pub(super) const MUL: u8 = 7;
pub(super) const POW: u8 = 8;
pub(super) const NEG: u8 = 8;
pub(super) const NOT: u8 = 10;
pub(super) const POS: u8 = 10;
pub(super) const PIPE: u8 = 11;
/// Precedence of a primary expression or traversal chain.
pub(super) const PRIMARY: u8 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Assoc {
    Left,
    Right,
    Non,
}

/// What an infix or postfix operator builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InfixKind {
    Binary(BinaryOp),
    /// `=>`.
    Pair,
    /// `| name(..)`.
    Pipe,
    /// `in`, which may be followed by a range.
    In,
    /// Postfix `asc` / `desc`.
    Order(Direction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Infix {
    pub(super) kind: InfixKind,
    pub(super) prec: u8,
    pub(super) assoc: Assoc,
}

impl Infix {
    const fn new(kind: InfixKind, prec: u8, assoc: Assoc) -> Self {
        Self { kind, prec, assoc }
    }

    const fn binary(op: BinaryOp, prec: u8, assoc: Assoc) -> Self {
        Self::new(InfixKind::Binary(op), prec, assoc)
    }

    /// Whether this operator may extend a left-hand side built at `lhs`.
    pub(super) const fn accepts_lhs(self, lhs: u8) -> bool {
        match self.assoc {
            Assoc::Left => lhs >= self.prec,
            Assoc::Right | Assoc::Non => lhs > self.prec,
        }
    }

    /// Minimum level for parsing the right-hand side.
    pub(super) const fn rhs_level(self) -> u8 {
        match self.assoc {
            Assoc::Right => self.prec,
            Assoc::Left | Assoc::Non => self.prec + 1,
        }
    }

    /// The operator token as written, for error messages.
    pub(super) fn symbol(self) -> &'static str {
        match self.kind {
            InfixKind::Binary(op) => op.as_str(),
            InfixKind::Pair => "=>",
            InfixKind::Pipe => "|",
            InfixKind::In => "in",
            InfixKind::Order(dir) => dir.as_str(),
        }
    }
}

/// The infix or postfix operator `token` starts, if any.
pub(super) fn infix(token: &Token<'_>) -> Option<Infix> {
    use Assoc::{Left, Non, Right};
    let op = match token {
        Token::FatArrow => Infix::new(InfixKind::Pair, PAIR, Right),
        Token::OrOr => Infix::binary(BinaryOp::Or, OR, Left),
        Token::AndAnd => Infix::binary(BinaryOp::And, AND, Left),
        Token::EqEq => Infix::binary(BinaryOp::Eq, COMPARE, Non),
        Token::NotEq => Infix::binary(BinaryOp::NotEq, COMPARE, Non),
        Token::Lt => Infix::binary(BinaryOp::Lt, COMPARE, Non),
        Token::LtEq => Infix::binary(BinaryOp::LtEq, COMPARE, Non),
        Token::Gt => Infix::binary(BinaryOp::Gt, COMPARE, Non),
        Token::GtEq => Infix::binary(BinaryOp::GtEq, COMPARE, Non),
        Token::Plus => Infix::binary(BinaryOp::Add, ADD, Left),
        Token::Minus => Infix::binary(BinaryOp::Sub, ADD, Left),
        Token::Star => Infix::binary(BinaryOp::Mul, MUL, Left),
        Token::Slash => Infix::binary(BinaryOp::Div, MUL, Left),
        Token::Percent => Infix::binary(BinaryOp::Mod, MUL, Left),
        Token::StarStar => Infix::binary(BinaryOp::Pow, POW, Right),
        Token::Pipe => Infix::new(InfixKind::Pipe, PIPE, Left),
        Token::Ident("in") => Infix::new(InfixKind::In, COMPARE, Non),
        Token::Ident("match") => Infix::binary(BinaryOp::Match, COMPARE, Non),
        Token::Ident("asc") => Infix::new(InfixKind::Order(Direction::Asc), ORDER, Left),
        Token::Ident("desc") => Infix::new(InfixKind::Order(Direction::Desc), ORDER, Left),
        _ => return None,
    };
    Some(op)
}
