//! Keeping the result within [`MAX_DEPTH`] without walking it.
//!
//! Every output entry carries an upper bound on how deep its finished value
//! nests (containers on its deepest path, as `liberty_value` counts them).
//! A value taken from the left document at input depth `d` nests at most
//! `MAX_DEPTH - d` levels, provided the left document stays within the
//! limit (every parsed document does); a patch value is measured; a built
//! container nests one level more than its deepest child. Patches made by
//! `create_patch` place every left value at its own depth, so the bound of
//! their result is at most `MAX_DEPTH` and nothing is walked. Only a patch
//! that moves a left value deeper than it was can exceed the bound; then
//! the result is measured once, in O(size).

use liberty_value::{MAX_DEPTH, Value};

use crate::Error;

/// The bound for a value at input depth `depth` of the left document.
pub(super) fn left_bound(depth: usize) -> usize {
    MAX_DEPTH.saturating_sub(depth)
}

/// How deep `value` nests, if at most [`MAX_DEPTH`] levels; else
/// [`Error::TooDeep`]. O(size), recursing at most `MAX_DEPTH + 1` levels.
pub(super) fn measure(value: &Value) -> Result<usize, Error> {
    nesting(value, MAX_DEPTH).ok_or(Error::TooDeep { limit: MAX_DEPTH })
}

/// The result, after checking that it nests at most [`MAX_DEPTH`] levels:
/// free when `bound` (an upper bound on its nesting) already says so.
pub(super) fn checked(result: Value, bound: usize) -> Result<Value, Error> {
    if bound > MAX_DEPTH {
        measure(&result)?;
    }
    Ok(result)
}

/// How deep `value` nests, if at most `limit` levels.
fn nesting(value: &Value, limit: usize) -> Option<usize> {
    match value {
        Value::Array(items) => container(items.iter(), limit),
        Value::Object(object) => container(object.iter().map(|(_, v)| v), limit),
        _ => Some(0),
    }
}

/// How deep a container of `children` nests, if at most `limit` levels.
fn container<'v>(mut children: impl Iterator<Item = &'v Value>, limit: usize) -> Option<usize> {
    let limit = limit.checked_sub(1)?;
    let deepest = children.try_fold(0, |deepest, child| {
        Some(deepest.max(nesting(child, limit)?))
    })?;
    Some(deepest + 1)
}

#[cfg(test)]
mod tests {
    use liberty_value::{Array, MAX_DEPTH, Value};

    use super::measure;

    fn nested(depth: usize) -> Value {
        (0..depth).fold(Value::Null, |inner, _| {
            Value::Array(Array::from(vec![inner]))
        })
    }

    #[test]
    fn measures_containers_on_the_deepest_path() {
        assert_eq!(measure(&Value::Null), Ok(0));
        assert_eq!(measure(&nested(3)), Ok(3));
        assert_eq!(measure(&nested(MAX_DEPTH)), Ok(MAX_DEPTH));
        assert!(measure(&nested(MAX_DEPTH + 1)).is_err());
    }
}
