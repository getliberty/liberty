//! `set`: writes a value at every target.

use liberty_value::Value;

use crate::context::Context;
use crate::error::Fault;
use crate::jsnum;
use crate::matcher::expression::{OpTarget, op_target, to_indices};
use crate::ops::attribute::{set_attribute, single};
use crate::ops::indices::{array_len, prepare_edits};
use crate::path::Expr;

pub(crate) fn apply(
    targets: &[Expr],
    value: Value,
    new: &Value,
    ctx: &mut Context,
) -> Result<Value, Fault> {
    let original_len = array_len(&value);
    let mut result = value;
    for target in targets {
        match op_target(target) {
            OpTarget::SelfRef => result = new.clone(),
            OpTarget::Indices => {
                let Value::Array(items) = &mut result else {
                    continue;
                };
                let indices = to_indices(target, original_len, ctx, true)?;
                prepare_edits(items, indices.len(), ctx)?;
                for i in indices {
                    // Writing at exactly the length appends; anything further
                    // out would leave holes, so it is dropped.
                    let len = items.len();
                    if jsnum::slot(i, len + 1) == Some(len) {
                        items.push(new.clone());
                    } else if let Some(slot) = jsnum::slot(i, len).and_then(|s| items.get_mut(s)) {
                        *slot = new.clone();
                    }
                }
            }
            OpTarget::Attribute(name) => {
                result = match result {
                    Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                        single(name, new.clone())
                    }
                    container @ (Value::Array(_) | Value::Object(_)) => {
                        set_attribute(container, name, new.clone(), ctx)?
                    }
                };
            }
            OpTarget::Compound => return Err(Fault::unsupported(target)),
        }
    }
    Ok(result)
}
