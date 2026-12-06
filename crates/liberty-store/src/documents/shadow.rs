//! The shadow of a stored document: the column `documents.idx`, a small
//! `jsonb` object holding only the top-level fields that pushed-down
//! filters, orders and expression indexes read, so neither a write's index
//! maintenance nor a pushed read parses the whole body (layout
//! "L-text-shadow", decision 2026-12-04-m2-write-path-provisional).
//!
//! [`SHADOW_KEYS`] is the one home of which fields the shadow holds; the
//! SQL mirror `liberty_sql.shadow` (migration 0007, the backfill and test
//! fixtures) is checked equal on every seeded row (`tests/it/seed.rs`).
//! Every other path is read through the virtual `doc` column.
//!
//! `_system` is here for the overlay perspectives' `_system.delete` test,
//! which `pushdown::view` reads through `idx` on every candidate row (audit
//! `pg/overlay-system-delete-parse`).

use liberty_value::{Object, Value};

/// The top-level fields the shadow holds, when the document has them. The
/// pushdown reads these through `idx` (`pushdown::ident`).
pub(crate) const SHADOW_KEYS: [&str; 3] = ["_createdAt", "_updatedAt", "_system"];

/// The shadow of `doc`: each of [`SHADOW_KEYS`] that `doc` holds, with its
/// value. `O(|SHADOW_KEYS|)` lookups; the values are shared, not copied.
pub(crate) fn shadow(doc: &Value) -> Value {
    let mut out = Object::new();
    for key in SHADOW_KEYS {
        if let Some(value) = doc.get(key) {
            out.insert(key, value.clone());
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use liberty_value::Value;

    use super::shadow;

    fn json(text: &str) -> Value {
        Value::from_slice(text.as_bytes()).unwrap()
    }

    #[test]
    fn shadow_keeps_only_the_shadow_keys() {
        let doc = json(
            r#"{"_id":"a","_type":"t","_updatedAt":"2026-01-02T00:00:00Z","title":"x","_createdAt":"2026-01-01T00:00:00Z"}"#,
        );
        assert_eq!(
            shadow(&doc).to_json_string(),
            r#"{"_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-02T00:00:00Z"}"#
        );
    }

    /// The overlay perspectives test `_system.delete` on every candidate
    /// row: read from the shadow, never from a parse of the body.
    #[test]
    fn shadow_holds_system() {
        let doc = json(r#"{"_id":"versions.r.a","_system":{"delete":true},"x":1}"#);
        assert_eq!(
            shadow(&doc).to_json_string(),
            r#"{"_system":{"delete":true}}"#
        );
    }

    #[test]
    fn missing_fields_are_absent_and_null_is_kept() {
        assert_eq!(shadow(&json(r#"{"_id":"a"}"#)).to_json_string(), "{}");
        assert_eq!(
            shadow(&json(r#"{"_createdAt":null}"#)).to_json_string(),
            r#"{"_createdAt":null}"#
        );
    }
}
