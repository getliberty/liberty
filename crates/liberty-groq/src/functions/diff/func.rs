//! The `diff::` namespace: `changedAny(before, after, selector)` and
//! `changedOnly(before, after, selector)` (groq-js `functions/diff.ts:85-109`).

use super::{changed_any, changed_only};
use crate::eval::Evaluator;
use crate::functions::{Call, Library};
use crate::ir::{Node, NodeKind, Selector};
use crate::source::DocumentSource;
use crate::value::Value;
use crate::{Error, Invariant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffFunc {
    ChangedAny,
    ChangedOnly,
}

pub(crate) struct DiffLib;

impl Library for DiffLib {
    type Func = DiffFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        let [before, after, selector] = call.args::<3>()?;
        let selector = selector_of(selector)?;
        let before = ev.eval(before, call.scope)?;
        let after = ev.eval(after, call.scope)?;
        let changed = match func {
            DiffFunc::ChangedAny => changed_any(ev, &before, &after, selector, call.scope)?,
            DiffFunc::ChangedOnly => changed_only(ev, &before, &after, selector, call.scope)?,
        };
        Ok(Value::Bool(changed))
    }
}

/// The selector argument. Lowering builds one at the function table's
/// `selector_arg` position, so anything else is an internal error.
pub(crate) fn selector_of(node: &Node) -> Result<&Selector, Error> {
    if let NodeKind::Selector(selector) = &node.kind {
        Ok(selector)
    } else {
        Err(Error::internal(Invariant::NotASelector, node.span))
    }
}
