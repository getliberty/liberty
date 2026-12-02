//! JSON equality that skips shared subtrees: two containers behind the same
//! pointer are equal without looking inside.

use crate::{Array, Object, Value};

impl Value {
    /// JSON equality: same scalars, arrays equal element by element, objects
    /// with the same keys and equal values in any order. `-0` equals `0`
    /// (both are written `0`).
    ///
    /// O(size of the unshared parts): containers that are [`Value::ptr_eq`]
    /// are not visited. Objects of more than 32 keys look keys up through
    /// their index; smaller ones try the same position first.
    #[expect(clippy::float_cmp, reason = "JSON number equality is exact")]
    pub fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => arrays_equal(a, b),
            (Self::Object(a), Self::Object(b)) => objects_equal(a, b),
            _ => false,
        }
    }
}

fn arrays_equal(a: &Array, b: &Array) -> bool {
    a.ptr_eq(b) || (a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.same_as(y)))
}

fn objects_equal(a: &Object, b: &Object) -> bool {
    if a.ptr_eq(b) {
        return true;
    }
    if a.len() != b.len() {
        return false;
    }
    // Keys are unique on both sides, so equal lengths and every key of `a`
    // found in `b` with an equal value means equal objects.
    a.iter().enumerate().all(|(i, (key, value))| {
        let theirs = match b.get_index(i) {
            Some((their_key, their_value)) if their_key == key => Some(their_value),
            _ => b.get(key),
        };
        theirs.is_some_and(|theirs| value.same_as(theirs))
    })
}

#[cfg(test)]
mod tests {
    use crate::Value;

    fn parse(text: &str) -> Value {
        match text.parse() {
            Ok(value) => value,
            Err(error) => unreachable!("test JSON {text}: {error}"),
        }
    }

    #[test]
    fn ignores_object_key_order() {
        assert!(parse(r#"{"a":1,"b":[1,2]}"#).same_as(&parse(r#"{"b":[1,2],"a":1}"#)));
    }

    #[test]
    fn tells_different_values_apart() {
        let pairs = [
            ("1", "2"),
            ("[1]", "[1,1]"),
            (r#"{"a":1}"#, r#"{"b":1}"#),
            (r#"{"a":1}"#, r#"{"a":1,"b":2}"#),
            ("null", "false"),
            (r#""a""#, r#""b""#),
        ];
        for (a, b) in pairs {
            assert!(!parse(a).same_as(&parse(b)), "{a} vs {b}");
        }
    }

    #[test]
    fn treats_negative_zero_as_zero() {
        assert!(Value::Number(-0.0).same_as(&Value::Number(0.0)));
    }
}
