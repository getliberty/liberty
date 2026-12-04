//! Three-valued logic (`&&`, `||`, `!`).
//!
//! `false` dominates `&&` and `true` dominates `||` regardless of the other
//! operand; otherwise any non-boolean operand makes the result null.
//!
//! GROQ expressions have no side effects, so the spec's "evaluate both sides"
//! and short-circuiting give the same result. The evaluator should therefore
//! call [`short_circuit`] after evaluating the left side and only evaluate the
//! right side (then call [`logical`]) when it returns `None`.

use crate::value::Value;

/// A binary logical operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LogicOp {
    /// `&&`
    And,
    /// `||`
    Or,
}

/// The result of `left op right` when `left` alone decides it (`false &&`,
/// `true ||`). The evaluator calls this before evaluating the right side.
pub fn short_circuit(op: LogicOp, left: &Value) -> Option<Value> {
    match (op, left) {
        (LogicOp::And, Value::Bool(false)) => Some(Value::Bool(false)),
        (LogicOp::Or, Value::Bool(true)) => Some(Value::Bool(true)),
        _ => None,
    }
}

/// `left op right` with both operands evaluated.
pub fn logical(op: LogicOp, left: &Value, right: &Value) -> Value {
    let (dominant, other) = match op {
        LogicOp::And => (false, true),
        LogicOp::Or => (true, false),
    };
    match (left.as_bool(), right.as_bool()) {
        (Some(l), _) if l == dominant => Value::Bool(dominant),
        (_, Some(r)) if r == dominant => Value::Bool(dominant),
        (Some(_), Some(_)) => Value::Bool(other),
        _ => Value::Null,
    }
}

/// Legacy GROQ (`0.1`) `left op right`: both operands are always evaluated and only two
/// booleans combine; anything else, `false && null` included, is null.
/// No value dominates, so there is no short circuit.
pub(crate) fn strict_logical(op: LogicOp, left: &Value, right: &Value) -> Value {
    match (left.as_bool(), right.as_bool()) {
        (Some(l), Some(r)) => Value::Bool(match op {
            LogicOp::And => l && r,
            LogicOp::Or => l || r,
        }),
        _ => Value::Null,
    }
}

/// `!value`.
pub(crate) fn not(value: &Value) -> Value {
    value.as_bool().map_or(Value::Null, |b| Value::Bool(!b))
}

#[cfg(test)]
mod tests {
    use super::{LogicOp, logical, not, short_circuit, strict_logical};
    use crate::value::Value;

    const T: Value = Value::Bool(true);
    const F: Value = Value::Bool(false);
    const N: Value = Value::Null;

    fn other() -> Value {
        Value::from("x")
    }

    fn and(l: &Value, r: &Value) -> Value {
        logical(LogicOp::And, l, r)
    }

    fn or(l: &Value, r: &Value) -> Value {
        logical(LogicOp::Or, l, r)
    }

    #[test]
    fn and_truth_table() {
        assert_eq!(and(&T, &T), T);
        assert_eq!(and(&T, &F), F);
        assert_eq!(and(&F, &T), F);
        assert_eq!(and(&F, &F), F);
        assert_eq!(and(&F, &N), F);
        assert_eq!(and(&N, &F), F);
        assert_eq!(and(&other(), &F), F);
        assert_eq!(and(&T, &N), N);
        assert_eq!(and(&N, &T), N);
        assert_eq!(and(&N, &N), N);
        assert_eq!(and(&T, &other()), N);
    }

    #[test]
    fn or_truth_table() {
        assert_eq!(or(&T, &T), T);
        assert_eq!(or(&T, &F), T);
        assert_eq!(or(&F, &T), T);
        assert_eq!(or(&F, &F), F);
        assert_eq!(or(&T, &N), T);
        assert_eq!(or(&N, &T), T);
        assert_eq!(or(&other(), &T), T);
        assert_eq!(or(&F, &N), N);
        assert_eq!(or(&N, &F), N);
        assert_eq!(or(&N, &N), N);
        assert_eq!(or(&F, &other()), N);
    }

    #[test]
    fn short_circuit_only_when_left_decides() {
        assert_eq!(short_circuit(LogicOp::And, &F), Some(F));
        assert_eq!(short_circuit(LogicOp::Or, &T), Some(T));
        for left in [T, N, other()] {
            assert_eq!(short_circuit(LogicOp::And, &left), None);
        }
        for left in [F, N, other()] {
            assert_eq!(short_circuit(LogicOp::Or, &left), None);
        }
    }

    #[test]
    fn short_circuit_agrees_with_full_evaluation() {
        let values = [T, F, N, other()];
        for op in [LogicOp::And, LogicOp::Or] {
            for left in &values {
                for right in &values {
                    let full = logical(op, left, right);
                    let lazy = short_circuit(op, left).unwrap_or_else(|| logical(op, left, right));
                    assert_eq!(lazy, full, "{op:?} {left:?} {right:?}");
                }
            }
        }
    }

    #[test]
    fn not_only_negates_booleans() {
        assert_eq!(not(&T), F);
        assert_eq!(not(&F), T);
        assert_eq!(not(&N), N);
        assert_eq!(not(&other()), N);
        assert_eq!(not(&Value::from(0.0)), N);
    }

    #[test]
    fn strict_logic_combines_only_booleans() {
        for op in [LogicOp::And, LogicOp::Or] {
            assert_eq!(strict_logical(op, &F, &N), N, "{op:?}");
            assert_eq!(strict_logical(op, &N, &T), N, "{op:?}");
            assert_eq!(strict_logical(op, &T, &other()), N, "{op:?}");
        }
        assert_eq!(strict_logical(LogicOp::And, &T, &F), F);
        assert_eq!(strict_logical(LogicOp::And, &T, &T), T);
        assert_eq!(strict_logical(LogicOp::Or, &F, &T), T);
        assert_eq!(strict_logical(LogicOp::Or, &F, &F), F);
    }
}
