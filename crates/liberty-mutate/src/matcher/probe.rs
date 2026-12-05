//! Reading JSON values the way the matcher sees them.

use liberty_value::{Object, Str, Value};

/// The three shapes the matcher distinguishes. `null` is a primitive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Container {
    Array,
    Object,
    Primitive,
}

pub(crate) fn container(value: &Value) -> Container {
    match value {
        Value::Array(_) => Container::Array,
        Value::Object(_) => Container::Object,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Container::Primitive,
    }
}

/// The keys of an object in JavaScript's `Object.keys` order: array-index
/// keys (`"0"`, `"17"`) ascending first, then the rest in insertion order.
pub(crate) fn js_keys(map: &Object) -> Vec<&Str> {
    let mut indices: Vec<(u32, &Str)> = map
        .keys()
        .filter_map(|k| array_index(k).map(|i| (i, k)))
        .collect();
    indices.sort_unstable_by_key(|(i, _)| *i);
    let mut keys: Vec<&Str> = indices.into_iter().map(|(_, k)| k).collect();
    keys.extend(map.keys().filter(|k| array_index(k).is_none()));
    keys
}

/// The positions (in insertion order) of the first `count` entries of an
/// object, in JavaScript's `Object.keys` order. Keys added after a value
/// was matched come after those `count` and are left out.
pub(crate) fn js_key_positions(map: &Object, count: usize) -> Vec<usize> {
    let count = count.min(map.len());
    let mut indices: Vec<(u32, usize)> = Vec::new();
    let mut names: Vec<usize> = Vec::with_capacity(count);
    for (position, key) in map.keys().take(count).enumerate() {
        match array_index(key) {
            Some(i) => indices.push((i, position)),
            None => names.push(position),
        }
    }
    if indices.is_empty() {
        return names;
    }
    indices.sort_unstable_by_key(|(i, _)| *i);
    let mut positions: Vec<usize> = indices.into_iter().map(|(_, p)| p).collect();
    positions.extend(names);
    positions
}

/// A canonical array index (`0` to `2^32 - 2`, no leading zeros).
pub(crate) fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|i| *i != u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_keys_like_javascript() {
        let value: Value = r#"{"b": 1, "10": 2, "a": 3, "2": 4, "01": 5}"#.parse().unwrap();
        let Value::Object(map) = value else {
            panic!("object expected");
        };
        let keys: Vec<&str> = js_keys(&map).into_iter().map(Str::as_str).collect();
        assert_eq!(keys, ["2", "10", "b", "a", "01"]);
    }
}
