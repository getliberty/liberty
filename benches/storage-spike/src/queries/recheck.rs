//! The Rust half of Q2b: parse the SQL candidates, re-check the exact GROQ
//! predicate and order them as GROQ would.

use anyhow::Result;
use serde_json::Value;

/// The exact GROQ predicate of Q2, evaluated on a deserialized document.
fn q2_matches(doc: &Value, cat: &str) -> bool {
    doc.get("_type").and_then(Value::as_str) == Some("article")
        && doc.pointer("/category/_ref").and_then(Value::as_str) == Some(cat)
}

/// Parse candidates, re-check the predicate, order by publishedAt desc, slice [0...20].
pub(super) fn recheck(rows: Vec<String>, cat: &str, sort: bool) -> Result<usize> {
    let mut docs = Vec::with_capacity(rows.len());
    for r in rows {
        let v: Value = serde_json::from_str(&r)?;
        if q2_matches(&v, cat) {
            docs.push(v);
        }
    }
    if sort {
        docs.sort_by_cached_key(q2_order_key);
    }
    docs.truncate(20);
    Ok(docs.len())
}

/// Sort key of `order(publishedAt desc)` plus the `id` tie-break, matching the SQL
/// `ORDER BY publishedAt DESC NULLS FIRST, id`: null/missing first (GROQ puts null first when
/// descending), then descending by code point, then `_id` ascending. Only string values occur
/// here; a real evaluator needs GROQ's full mixed-type order.
fn q2_order_key(v: &Value) -> (bool, std::cmp::Reverse<Option<String>>, String) {
    let published = v
        .get("publishedAt")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let id = v
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    (published.is_some(), std::cmp::Reverse(published), id)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::q2_order_key;

    #[test]
    fn q2_order_puts_missing_first_then_desc_then_id() {
        let mut docs = [
            json!({"_id": "b", "publishedAt": "2024-01-01T00:00:00Z"}),
            json!({"_id": "z", "publishedAt": "2025-01-01T00:00:00Z"}),
            json!({"_id": "c"}),
            json!({"_id": "a", "publishedAt": "2024-01-01T00:00:00Z"}),
            json!({"_id": "d", "publishedAt": null}),
        ];
        docs.sort_by_cached_key(q2_order_key);
        let ids: Vec<&str> = docs.iter().filter_map(|d| d["_id"].as_str()).collect();
        assert_eq!(ids, ["c", "d", "z", "a", "b"]);
    }
}
