//! Evaluates filters (`[_key=="a"]`, `[@ > 5]`, `[asset._ref?]`) with
//! JavaScript comparison semantics.

use std::cmp::Ordering;

use liberty_value::{Str, Value, compare_utf16};

use crate::error::Fault;
use crate::jsnum;
use crate::matcher::probe::{Container, container};
use crate::path::{Comparator, Constraint, ConstraintTarget, Literal, Test};

/// Whether `probe` passes the filter.
pub(crate) fn test_constraint(constraint: &Constraint, probe: &Value) -> Result<bool, Fault> {
    let names: &[Str] = match &constraint.lhs {
        ConstraintTarget::SelfRef => {
            if container(probe) != Container::Primitive {
                return Ok(false);
            }
            return test(&constraint.test, probe);
        }
        ConstraintTarget::Attribute(name) => std::slice::from_ref(name),
        ConstraintTarget::Path(names) => names,
    };
    let mut cursor = probe;
    for name in names {
        let Value::Object(map) = cursor else {
            return Ok(false);
        };
        let Some(next) = map.get(name) else {
            return Ok(false);
        };
        cursor = next;
    }
    if container(cursor) != Container::Primitive {
        // The attribute holds a collection.
        return Ok(false);
    }
    test(&constraint.test, cursor)
}

fn test(test: &Test, lhs: &Value) -> Result<bool, Fault> {
    match test {
        Test::Exists => Ok(true),
        Test::Compare(op, rhs) => compare(lhs, *op, rhs),
    }
}

/// `lhs <op> rhs` as JavaScript evaluates it; `lhs` is a primitive.
fn compare(lhs: &Value, op: Comparator, rhs: &Literal) -> Result<bool, Fault> {
    Ok(match op {
        Comparator::Eq => strict_equals(lhs, rhs),
        Comparator::Neq => !strict_equals(lhs, rhs),
        Comparator::Lt => relation(lhs, rhs)? == Some(Ordering::Less),
        Comparator::Gt => relation(lhs, rhs)? == Some(Ordering::Greater),
        Comparator::Lte => matches!(relation(lhs, rhs)?, Some(Ordering::Less | Ordering::Equal)),
        Comparator::Gte => matches!(
            relation(lhs, rhs)?,
            Some(Ordering::Greater | Ordering::Equal)
        ),
    })
}

/// `===`
fn strict_equals(lhs: &Value, rhs: &Literal) -> bool {
    match (lhs, rhs) {
        (Value::String(a), Literal::String(b)) => a == b,
        (Value::Number(a), Literal::Number(b)) => Some(*a) == Some(*b),
        (Value::Bool(a), Literal::Boolean(b)) => a == b,
        _ => false,
    }
}

/// The abstract relational comparison: strings compare by UTF-16 code
/// units, everything else as numbers; `None` when a side is `NaN`.
fn relation(lhs: &Value, rhs: &Literal) -> Result<Option<Ordering>, Fault> {
    if let (Value::String(a), Literal::String(b)) = (lhs, rhs) {
        return Ok(Some(compare_utf16(a, b)));
    }
    let a = match lhs {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => *n,
        Value::String(s) => jsnum::parse_string(s)?,
        Value::Array(_) | Value::Object(_) => f64::NAN,
    };
    let b = match rhs {
        Literal::String(s) => jsnum::parse_string(s)?,
        Literal::Number(n) => *n,
        Literal::Boolean(b) => f64::from(u8::from(*b)),
    };
    Ok(a.partial_cmp(&b))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::path::{Expr, Path};

    #[test]
    fn constraint_cases() {
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/matcher_cases.json"
        ));
        let all: Value = serde_json::from_str(text).expect("the fixture is JSON");
        let cases = all["constraints"]
            .as_array()
            .cloned()
            .expect("the fixture holds an array");
        assert_eq!(cases.len(), 23);
        for case in cases {
            let filter = case["filter"].as_str().expect("the fixture holds a string");
            let parsed = Path::parse(filter).unwrap_or_else(|e| panic!("{e}"));
            let Expr::Union(nodes) = parsed.expr() else {
                panic!("{filter} is not bracketed");
            };
            let Some(Expr::Constraint(constraint)) = nodes.first() else {
                panic!("{filter} is not a filter");
            };
            let probe = liberty_value::Value::try_from(&case["probe"]).unwrap();
            let got = test_constraint(constraint, &probe).unwrap();
            assert_eq!(Value::Bool(got), case["expected"], "{case}");
        }
    }
}
