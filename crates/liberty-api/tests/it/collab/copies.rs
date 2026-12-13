//! A client's copies of a document, kept as `@sanity/mutator`
//! `Document.applyIncoming` keeps HEAD: `effects.apply` applied (mendoza)
//! to the copy without `_rev`, the result at `_rev = resultRev`
//! ([`studio_apply`]). Written independently of the server's
//! `apply_effect`, so the two cannot share a mistake.

use std::collections::BTreeMap;

use liberty_mendoza::{Patch, apply_patch};
use liberty_value::{Str, Value};

/// `@sanity/mutator` `applyToHead` with effects: `apply` on the copy
/// without `_rev`; a document must come out (or `null`), at `rev`.
pub(super) fn studio_apply(
    head: Option<&Value>,
    apply: &serde_json::Value,
    rev: &str,
) -> Result<Option<Value>, String> {
    let wire: Value = apply.to_string().parse().map_err(|e| format!("{e}"))?;
    let patch = Patch::from_value(&wire).map_err(|e| format!("effects.apply: {e}"))?;
    let mut base = head.cloned().unwrap_or(Value::Null);
    if let Value::Object(object) = &mut base {
        object.shift_remove("_rev");
    }
    let next = apply_patch(&base, &patch)
        .map_err(|e| format!("effects do not apply (Studio falls back): {e}"))?;
    match next {
        Value::Null => Ok(None),
        Value::Object(mut object) if object.get("_id").and_then(Value::as_str).is_some() => {
            object.insert("_rev", Value::String(Str::new(rev)));
            Ok(Some(Value::Object(object)))
        }
        other => Err(format!(
            "effects give no document: {}",
            other.to_json_string()
        )),
    }
}

/// Sets copy `id` to `doc`, or drops it.
pub(super) fn set(copies: &mut BTreeMap<String, Value>, id: &str, doc: Option<Value>) {
    match doc {
        Some(doc) => copies.insert(id.to_owned(), doc),
        None => copies.remove(id),
    };
}

/// A copy as JSON, key order aside (`_rev` is last in a copy, anywhere in
/// a stored body: no comparison here depends on key order).
pub(super) fn json(doc: Option<&Value>) -> serde_json::Value {
    doc.map_or(serde_json::Value::Null, |doc| {
        serde_json::from_str(&doc.to_json_string()).unwrap()
    })
}
