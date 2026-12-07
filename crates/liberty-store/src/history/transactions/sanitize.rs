//! Grant-boundary sanitization for history transactions (M5 Task G2a B3 / I1):
//! when a document crosses a read-grant visibility boundary (denied before →
//! allowed after, or allowed before → denied after), raw log `effects` and
//! `mutations` would leak the denied body via `revert`/`apply` or patch ops.
//! Reconstructs `before` via [`apply_effect`] (Plan Assumption D2) and
//! synthesizes clean create/delete effects and mutations. Human review: auth.

use std::collections::HashSet;
use std::sync::Arc;

use liberty_core::{Rev, TransactionId};
use liberty_mendoza::Patch;
use liberty_value::Value;
use serde::Deserialize;

use crate::error::StoreError;
use crate::log::{apply_effect, effects_value, invalid, mutations_naming};

/// Retain permitted raw operations and append replacements in document
/// order. Created only when the caller requested mutations.
pub(super) struct Mutations<'a> {
    text: &'a str,
    raw_ids: HashSet<&'a str>,
    extras: Vec<String>,
}

#[derive(Deserialize)]
struct RevertOnly {
    revert: serde_json::Value,
}

/// Reconstructs the pre-transaction document body from `after` (or `Null` for
/// a delete) and the stored `revert` patch via [`apply_effect`] (Plan D2).
pub(super) fn before_from_revert(
    id: &str,
    after: Option<&Value>,
    effect_json: &str,
    txn: &TransactionId,
) -> Result<Option<Value>, StoreError> {
    let parsed: RevertOnly =
        serde_json::from_str(effect_json).map_err(|e| invalid("txn_log.effects", id, e))?;
    let patch =
        Patch::from_json(&parsed.revert).map_err(|e| invalid("txn_log.effects.revert", id, e))?;
    let base = after.unwrap_or(&Value::Null);
    let rev = Rev::from(txn.clone());
    let before =
        apply_effect(base, &patch, &rev).map_err(|e| invalid("txn_log.effects.revert", id, e))?;
    Ok((!matches!(before, Value::Null)).then_some(before))
}

/// Synthesizes a clean create (`null -> after`) view for a document that was
/// denied before this transaction and allowed after it.
pub(super) fn sanitized_create(
    id: &str,
    after: &Value,
    mutations: Option<&mut Mutations<'_>>,
) -> Result<Arc<str>, StoreError> {
    let effects = encode_effects(id, &Value::Null, after)?;
    if let Some(ops) = mutations {
        ops.extras.push(format!(
            r#"{{"createOrReplace":{}}}"#,
            after.to_json_string()
        ));
    }
    Ok(effects)
}

/// Replace a change that hides the new document with a clean delete.
pub(super) fn sanitized_delete(
    id: &str,
    before: &Value,
    mutations: Option<&mut Mutations<'_>>,
) -> Result<Arc<str>, StoreError> {
    let effects = encode_effects(id, before, &Value::Null)?;
    if let Some(ops) = mutations {
        let id_json = serde_json::to_string(id).map_err(|e| invalid("txn_index.doc_ids", id, e))?;
        ops.extras
            .push(format!(r#"{{"delete":{{"id":{id_json}}}}}"#));
    }
    Ok(effects)
}

fn encode_effects(id: &str, before: &Value, after: &Value) -> Result<Arc<str>, StoreError> {
    let effects = effects_value(before, after).map_err(|e| invalid("txn_log.effects", id, e))?;
    Ok(Arc::from(effects.to_json_string()))
}

impl<'a> Mutations<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            text,
            raw_ids: HashSet::new(),
            extras: Vec::new(),
        }
    }

    pub(super) fn retain(&mut self, id: &'a str) {
        self.raw_ids.insert(id);
    }

    /// Keep only permitted raw operations, then append replacements.
    pub(super) fn finish(self) -> Result<Arc<str>, StoreError> {
        let kept_raw = mutations_naming(self.text, |id| self.raw_ids.contains(id))?;
        let extras = &self.extras;
        if extras.is_empty() {
            return Ok(kept_raw);
        }
        let inner = kept_raw
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or_else(|| invalid("txn_log.mutations", &*kept_raw, "not a JSON array"))?;
        let mut out = String::with_capacity(
            kept_raw.len() + extras.iter().map(|s| s.len() + 1).sum::<usize>(),
        );
        out.push('[');
        if !inner.is_empty() {
            out.push_str(inner);
        }
        let mut has_any = !inner.is_empty();
        for extra in extras {
            if has_any {
                out.push(',');
            }
            out.push_str(extra);
            has_any = true;
        }
        out.push(']');
        Ok(Arc::from(out))
    }
}

#[cfg(test)]
mod tests {
    use liberty_value::Value;

    use super::sanitized_create;

    /// Synthesized effects write numbers as `JSON.stringify` does, like the
    /// effects stored at commit.
    #[test]
    fn synthesized_effects_write_numbers_as_javascript_does() {
        let after: Value = r#"{"_id":"a","n":[1e-6,1e17,9007199254740994]}"#.parse().unwrap();
        let effects = sanitized_create("a", &after, None).unwrap();
        assert!(
            effects.contains("[0.000001,100000000000000000,9007199254740994]"),
            "{effects}"
        );
        assert!(effects.starts_with(r#"{"apply":"#), "{effects}");
    }
}
