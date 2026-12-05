//! Attribute reads and writes with `@sanity/mutator`'s container rules.

use liberty_value::{Object, Str, Value};

use crate::context::Context;
use crate::error::{ApplyFault, Fault};
use crate::matcher::probe::array_index;

/// `hasOwnProperty` on an object or array; `false` for primitives.
pub(crate) fn has_attribute(value: &Value, name: &str) -> bool {
    match value {
        Value::Object(map) => map.get(name).is_some(),
        Value::Array(items) => {
            name == "length"
                || array_index(name)
                    .is_some_and(|i| usize::try_from(i).is_ok_and(|i| i < items.len()))
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

/// Sets an attribute of an object. On an array this copies the elements to
/// index-named attributes first (`Object.assign({}, array)`); on a
/// primitive it fails. The copy costs one work unit per element.
pub(crate) fn set_attribute(
    value: Value,
    name: &str,
    new: Value,
    ctx: &mut Context,
) -> Result<Value, Fault> {
    let mut map = match value {
        Value::Object(map) => map,
        Value::Array(items) => {
            ctx.charge(items.len())?;
            let mut map = Object::builder();
            for (i, item) in items.iter().enumerate() {
                map.insert(Str::from(i.to_string()), item.clone());
            }
            map.build()
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            return Err(ApplyFault::NotAContainer.into());
        }
    };
    map.insert(name, new);
    Ok(Value::Object(map))
}

/// An object holding just `name: new` (writing below a primitive replaces
/// it).
pub(crate) fn single(name: &str, new: Value) -> Value {
    let mut map = Object::builder();
    map.insert(name, new);
    Value::Object(map.build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_array_has_its_canonical_indices_and_length() {
        let array: Value = "[10, 20, 30]".parse().unwrap();
        for name in ["0", "2", "length"] {
            assert!(has_attribute(&array, name), "{name}");
        }
        for name in ["3", "01", "+1", "-0", "1.0", " 1", "", "4294967295"] {
            assert!(!has_attribute(&array, name), "{name}");
        }
    }
}
