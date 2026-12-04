//! Operator semantics: pure functions over [`Value`](crate::Value).

mod arithmetic;
mod comparison;
mod equality;
mod logic;
mod match_terms;
mod membership;
mod meter;
mod operator;
mod order;
mod text_match;
mod text_query;

pub use comparison::partial_compare;
pub use equality::equal;
pub(crate) use equality::{ByHash, EqKey, Equality};
pub use logic::{LogicOp, logical, short_circuit};
pub(crate) use membership::MemberSet;
pub use membership::{RangeEnd, in_range};
pub(crate) use meter::{Meter, Work};
pub(crate) use operator::Operator;
pub use operator::{BinaryOp, UnaryOp, binary, unary};
pub(crate) use order::OrderRules;
pub use order::{Direction, total_compare};
pub use text_match::MatchPattern;
pub(crate) use text_match::MatchRules;
