//! The `delta::` namespace (listener filters): `operation()` and
//! `changedAny(selector)` / `changedOnly(selector)` over the evaluation's
//! `before()` and `after()` documents (groq-js `functions/delta.ts`).

use super::diff::{changed_any, changed_only, selector_of};
use super::{Call, Library};
use crate::Error;
use crate::eval::Evaluator;
use crate::source::DocumentSource;
use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeltaFunc {
    Operation,
    ChangedAny,
    ChangedOnly,
}

pub(crate) struct DeltaLib;

impl Library for DeltaLib {
    type Func = DeltaFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        let cx = ev.context();
        // groq-js `scope.context.before || NULL_VALUE`: absent and `null`
        // are the same.
        let before = cx.before.as_ref().filter(|value| !value.is_null());
        let after = cx.after.as_ref().filter(|value| !value.is_null());
        match func {
            DeltaFunc::Operation => Ok(operation(before.is_some(), after.is_some())),
            DeltaFunc::ChangedAny | DeltaFunc::ChangedOnly => {
                let [selector] = call.args::<1>()?;
                let selector = selector_of(selector)?;
                let (before, after) = (
                    before.unwrap_or(&Value::Null),
                    after.unwrap_or(&Value::Null),
                );
                let changed = if func == DeltaFunc::ChangedAny {
                    changed_any(ev, before, after, selector, call.scope)?
                } else {
                    changed_only(ev, before, after, selector, call.scope)?
                };
                Ok(Value::Bool(changed))
            }
        }
    }
}

/// groq-js `delta::operation` (`delta.ts:9-27`).
fn operation(has_before: bool, has_after: bool) -> Value {
    match (has_before, has_after) {
        (true, true) => Value::from("update"),
        (false, true) => Value::from("create"),
        (true, false) => Value::from("delete"),
        (false, false) => Value::Null,
    }
}
