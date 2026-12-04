//! Operator dispatch: one entry point per operator arity.

use std::cmp::Ordering;

use super::comparison::legacy_compare;
use super::equality::{Equality, legacy_equal};
use super::logic::{LogicOp, strict_logical};
use super::text_match::MatchRules;
use super::{arithmetic, equal, logic, membership, partial_compare, text_match};
use crate::value::Value;

/// A binary operator whose operands are both evaluated before it applies.
///
/// `in` with a range literal on the right is [`in_range`](super::in_range),
/// since a range is not a value. `&&` and `||` are not here: they may skip
/// their right side, see [`short_circuit`](super::short_circuit).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    /// `==`
    Equal,
    /// `!=`
    NotEqual,
    /// `<`
    Less,
    /// `<=`
    LessOrEqual,
    /// `>`
    Greater,
    /// `>=`
    GreaterOrEqual,
    /// `in` (array or path on the right)
    In,
    /// `match`
    Match,
    /// `+`
    Add,
    /// `-`
    Subtract,
    /// `*`
    Multiply,
    /// `/`
    Divide,
    /// `%`
    Remainder,
    /// `**`
    Power,
}

/// A prefix operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    /// `!`
    Not,
    /// `-`
    Negate,
    /// `+`
    Plus,
}

/// Applies `op` to two evaluated operands. Never fails: undefined
/// combinations give null.
pub fn binary(op: BinaryOp, left: &Value, right: &Value) -> Value {
    match op {
        BinaryOp::Equal => Value::Bool(equal(left, right)),
        BinaryOp::NotEqual => Value::Bool(!equal(left, right)),
        BinaryOp::Less => compared(left, right, Ordering::is_lt),
        BinaryOp::LessOrEqual => compared(left, right, Ordering::is_le),
        BinaryOp::Greater => compared(left, right, Ordering::is_gt),
        BinaryOp::GreaterOrEqual => compared(left, right, Ordering::is_ge),
        BinaryOp::In => membership::contains(left, right),
        BinaryOp::Match => text_match::text_match(left, right),
        BinaryOp::Add => arithmetic::add(left, right),
        BinaryOp::Subtract => arithmetic::subtract(left, right),
        BinaryOp::Multiply => arithmetic::multiply(left, right),
        BinaryOp::Divide => arithmetic::divide(left, right),
        BinaryOp::Remainder => arithmetic::remainder(left, right),
        BinaryOp::Power => arithmetic::power(left, right),
    }
}

/// A strict binary operator as lowering resolved it: the operator and the
/// rules it is evaluated with, fixed once per query (`GroqVersion`), so
/// evaluation dispatches on this value and never on a version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Operator {
    /// GROQ 1.x: [`binary`].
    Modern(BinaryOp),
    /// Legacy GROQ `0.1`.
    Legacy(BinaryOp),
    /// Legacy `&&` / `||`: both sides evaluated, only booleans combine
    /// ([`strict_logical`]).
    LegacyLogic(LogicOp),
}

impl Operator {
    /// The operator applied to two evaluated operands.
    pub(crate) fn apply(self, left: &Value, right: &Value) -> Value {
        match self {
            Self::Modern(op) => binary(op, left, right),
            Self::Legacy(op) => legacy_binary(op, left, right),
            Self::LegacyLogic(op) => strict_logical(op, left, right),
        }
    }

    /// The equality `in` tests array elements with, when this is `in`
    /// (`membership::contains`, `legacy_contains`): for callers that pay
    /// each comparison as it runs.
    pub(crate) fn membership(self) -> Option<Equality> {
        match self {
            Self::Modern(BinaryOp::In) => Some(Equality::Groq),
            Self::Legacy(BinaryOp::In) => Some(Equality::Legacy),
            Self::Modern(_) | Self::Legacy(_) | Self::LegacyLogic(_) => None,
        }
    }

    /// The written operator, if it is one of [`BinaryOp`].
    pub(crate) fn binary_op(self) -> Option<BinaryOp> {
        match self {
            Self::Modern(op) | Self::Legacy(op) => Some(op),
            Self::LegacyLogic(_) => None,
        }
    }
}

/// Legacy GROQ `0.1` operators: comparisons are never null (L1), equality
/// and `in` never find null (L4), `match` follows [`MatchRules::Legacy`]
/// (L3), `+`/`-` wrap integers and print datetimes (L12, L14); the rest
/// are [`binary`].
fn legacy_binary(op: BinaryOp, left: &Value, right: &Value) -> Value {
    let ordered =
        |test: fn(Ordering) -> bool| Value::Bool(legacy_compare(left, right).is_some_and(test));
    match op {
        BinaryOp::Equal => Value::Bool(legacy_equal(left, right)),
        BinaryOp::NotEqual => Value::Bool(!legacy_equal(left, right)),
        BinaryOp::Less => ordered(Ordering::is_lt),
        BinaryOp::LessOrEqual => ordered(Ordering::is_le),
        BinaryOp::Greater => ordered(Ordering::is_gt),
        BinaryOp::GreaterOrEqual => ordered(Ordering::is_ge),
        BinaryOp::In => membership::legacy_contains(left, right),
        BinaryOp::Match => MatchRules::Legacy.text_match(left, right),
        BinaryOp::Add => arithmetic::legacy_add(left, right),
        BinaryOp::Subtract => arithmetic::legacy_subtract(left, right),
        BinaryOp::Multiply | BinaryOp::Divide | BinaryOp::Remainder | BinaryOp::Power => {
            binary(op, left, right)
        }
    }
}

/// Applies `op` to an evaluated operand; null when undefined for its type.
pub fn unary(op: UnaryOp, operand: &Value) -> Value {
    match op {
        UnaryOp::Not => logic::not(operand),
        UnaryOp::Negate => arithmetic::negate(operand),
        UnaryOp::Plus => arithmetic::plus(operand),
    }
}

fn compared(left: &Value, right: &Value, test: fn(Ordering) -> bool) -> Value {
    partial_compare(left, right).map_or(Value::Null, |ordering| Value::Bool(test(ordering)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{BinaryOp, Operator, UnaryOp, binary, unary};
    use crate::semantics::LogicOp;
    use crate::value::Value;

    fn eval(op: BinaryOp, left: serde_json::Value, right: serde_json::Value) -> serde_json::Value {
        binary(op, &Value::from(left), &Value::from(right)).to_json()
    }

    #[test]
    fn equality_never_returns_null() {
        assert_eq!(eval(BinaryOp::Equal, json!(1), json!(null)), json!(false));
        assert_eq!(eval(BinaryOp::NotEqual, json!(1), json!(null)), json!(true));
        assert_eq!(eval(BinaryOp::Equal, json!(null), json!(null)), json!(true));
        assert_eq!(eval(BinaryOp::NotEqual, json!([]), json!([])), json!(true));
        assert_eq!(eval(BinaryOp::Equal, json!({}), json!({})), json!(false));
    }

    #[test]
    fn comparisons_use_partial_order() {
        assert_eq!(eval(BinaryOp::Less, json!(1), json!(2)), json!(true));
        assert_eq!(eval(BinaryOp::LessOrEqual, json!(2), json!(2)), json!(true));
        assert_eq!(
            eval(BinaryOp::Greater, json!("a"), json!("z")),
            json!(false)
        );
        assert_eq!(
            eval(BinaryOp::GreaterOrEqual, json!(true), json!(false)),
            json!(true)
        );
        assert_eq!(eval(BinaryOp::Greater, json!(2), json!("1")), json!(null));
        assert_eq!(eval(BinaryOp::Less, json!(null), json!(null)), json!(null));
        assert_eq!(
            eval(BinaryOp::LessOrEqual, json!([1]), json!([1])),
            json!(null)
        );
    }

    #[test]
    fn dispatches_every_binary_operator() {
        assert_eq!(eval(BinaryOp::In, json!(2), json!([1, 2])), json!(true));
        assert_eq!(
            eval(BinaryOp::Match, json!("Hello"), json!("hel*")),
            json!(true)
        );
        assert_eq!(eval(BinaryOp::Add, json!(1), json!(2)), json!(3));
        assert_eq!(eval(BinaryOp::Subtract, json!(1), json!(2)), json!(-1));
        assert_eq!(eval(BinaryOp::Multiply, json!(3), json!(2)), json!(6));
        assert_eq!(eval(BinaryOp::Divide, json!(3), json!(2)), json!(1.5));
        assert_eq!(eval(BinaryOp::Remainder, json!(3), json!(2)), json!(1));
        assert_eq!(eval(BinaryOp::Power, json!(3), json!(2)), json!(9));
    }

    #[test]
    fn dispatches_every_unary_operator() {
        assert_eq!(unary(UnaryOp::Not, &Value::Bool(true)), Value::Bool(false));
        assert_eq!(
            unary(UnaryOp::Negate, &Value::Number(1.0)),
            Value::Number(-1.0)
        );
        assert_eq!(unary(UnaryOp::Plus, &Value::from("1")), Value::Null);
    }

    fn legacy(
        op: BinaryOp,
        left: serde_json::Value,
        right: serde_json::Value,
    ) -> serde_json::Value {
        Operator::Legacy(op)
            .apply(&Value::from(left), &Value::from(right))
            .to_json()
    }

    #[test]
    fn legacy_comparisons_are_never_null() {
        assert_eq!(legacy(BinaryOp::Less, json!(1), json!(null)), json!(false));
        assert_eq!(
            legacy(BinaryOp::Greater, json!([1]), json!([1])),
            json!(false)
        );
        assert_eq!(
            legacy(BinaryOp::Greater, json!("A"), json!("a")),
            json!(true)
        );
        assert_eq!(
            legacy(BinaryOp::GreaterOrEqual, json!(2), json!(1)),
            json!(true)
        );
    }

    #[test]
    fn legacy_dispatches_every_operator() {
        assert_eq!(
            legacy(BinaryOp::Equal, json!(null), json!(null)),
            json!(false)
        );
        assert_eq!(
            legacy(BinaryOp::NotEqual, json!(null), json!(null)),
            json!(true)
        );
        assert_eq!(
            legacy(BinaryOp::In, json!(null), json!([null])),
            json!(false)
        );
        assert_eq!(
            legacy(BinaryOp::Match, json!("a"), json!(null)),
            json!(null)
        );
        assert_eq!(legacy(BinaryOp::Add, json!(1), json!(2)), json!(3));
        assert_eq!(legacy(BinaryOp::Subtract, json!(1), json!(2)), json!(-1));
        assert_eq!(legacy(BinaryOp::Multiply, json!(3), json!(2)), json!(6));
        assert_eq!(
            Operator::LegacyLogic(LogicOp::And)
                .apply(&Value::Bool(false), &Value::Null)
                .to_json(),
            json!(null)
        );
        assert_eq!(
            Operator::Modern(BinaryOp::Equal)
                .apply(&Value::Null, &Value::Null)
                .to_json(),
            json!(true)
        );
    }
}
