//! `setIfMissing`: writes a value where the attribute does not exist.

use liberty_value::Value;

use crate::context::Context;
use crate::error::{ApplyFault, Fault};
use crate::matcher::expression::{OpTarget, op_target};
use crate::matcher::probe::{Container, container};
use crate::ops::attribute::{has_attribute, set_attribute, single};
use crate::path::Expr;

/// What the targets decided, so that the value is changed once at the end
/// instead of copied per target.
enum Outcome<'a> {
    Unchanged,
    /// The value with this attribute set.
    SetOnValue(&'a str),
    /// A fresh object with only this attribute.
    Single(&'a str),
}

/// Index targets are ignored (Content Lake rejects nulls in arrays).
///
/// As in the original, each missing attribute is set on the value as it was
/// before this operation, so with several missing targets only the last
/// one sticks.
pub(crate) fn apply(
    targets: &[Expr],
    value: Value,
    new: &Value,
    ctx: &mut Context,
) -> Result<Value, Fault> {
    let value_is_primitive = container(&value) == Container::Primitive;
    let mut outcome = Outcome::Unchanged;
    for target in targets {
        match op_target(target) {
            OpTarget::Indices => {}
            OpTarget::Attribute(name) => {
                if matches!(outcome, Outcome::Unchanged) && value_is_primitive {
                    outcome = Outcome::Single(name);
                } else if !has(&outcome, &value, name) {
                    if value_is_primitive {
                        return Err(ApplyFault::NotAContainer.into());
                    }
                    outcome = Outcome::SetOnValue(name);
                }
            }
            OpTarget::SelfRef | OpTarget::Compound => return Err(Fault::unsupported(target)),
        }
    }
    match outcome {
        Outcome::Unchanged => Ok(value),
        Outcome::SetOnValue(name) => set_attribute(value, name, new.clone(), ctx),
        Outcome::Single(name) => Ok(single(name, new.clone())),
    }
}

/// Whether the value as `outcome` would leave it has attribute `name`.
fn has(outcome: &Outcome<'_>, value: &Value, name: &str) -> bool {
    match outcome {
        Outcome::Unchanged => has_attribute(value, name),
        Outcome::Single(set) => *set == name,
        // Setting an attribute turns an array into an object keyed by
        // index, which has no `length`.
        Outcome::SetOnValue(set) => {
            *set == name
                || (has_attribute(value, name) && !(value.as_array().is_some() && name == "length"))
        }
    }
}
