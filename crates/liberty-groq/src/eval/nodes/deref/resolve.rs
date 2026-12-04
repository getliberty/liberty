//! `->`: resolving `_ref` through [`DocumentSource::get`] (groq-js 03efc92
//! `evaluate.ts:452-515` `Deref`), from the documents a map fetched ahead
//! ([`batch`](super::batch)) when it did.

use crate::Error;
use crate::eval::{Evaluator, Scope, probe_bytes};
use crate::ir::Node;
use crate::source::DocumentSource;
use crate::value::Value;

/// The document `base`'s `_ref` points at; null when it has none.
pub(crate) fn eval<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Node,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    let reference = ev.eval(base, scope)?;
    resolve(ev, &reference)
}

/// The document `reference` points at: null unless it is an object whose
/// `_ref` is a string naming a visible document (a missing or weak target
/// is null too). A document fetched ahead costs no lookup; otherwise one
/// source lookup, O(1) for [`crate::MemorySource`].
pub(crate) fn resolve<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    reference: &Value,
) -> Result<Value, Error> {
    let Some(id) = ref_id(reference) else {
        return Ok(Value::Null);
    };
    // The lookup hashes the id (SEC-15), fetched ahead or not.
    ev.read(probe_bytes(id.len()))?;
    if let Some(found) = ev.prefetched().get(id) {
        return Ok(found.clone());
    }
    // A missing or invisible document dereferences to null (documented
    // outcome, not a hidden failure: lookup errors propagate above).
    Ok(ev.source().get_one(id)?.unwrap_or(Value::Null))
}

/// The `_ref` of `reference` when it is an object with a string `_ref`.
pub(super) fn ref_id(reference: &Value) -> Option<&str> {
    match reference.as_object()?.get("_ref")? {
        Value::String(id) => Some(id),
        _ => None,
    }
}
