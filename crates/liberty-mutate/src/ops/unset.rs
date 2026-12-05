//! `unset`: removes attributes and array elements.

use liberty_value::Value;

use crate::context::Context;
use crate::error::Fault;
use crate::matcher::expression::name;
use crate::ops::indices::{remove_indices, targets_to_indices};
use crate::path::Expr;

pub(crate) fn apply(targets: &[Expr], value: Value, ctx: &mut Context) -> Result<Value, Fault> {
    match value {
        Value::Array(items) => {
            let indices = targets_to_indices(targets, Some(items.len()), ctx, false)?;
            Ok(Value::Array(remove_indices(items, &indices, ctx)?))
        }
        Value::Object(mut map) => {
            for target in targets {
                // Copies a shared object only if the key is there.
                map.shift_remove(name(target));
            }
            Ok(Value::Object(map))
        }
        primitive @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) => {
            Ok(primitive)
        }
    }
}
