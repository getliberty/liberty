//! `_score` → `_pos`, as groq-js's own runner compares scored results.
//!
//! The suite's expected results carry `_pos`, a 1-based rank among the
//! distinct `_score` values (highest first), instead of raw scores. This is a
//! port of `replaceScoreWithPos` in groq-js `test/generate.cjs:93-127`,
//! applied to the actual value only (`generate.cjs:241`).

use std::cmp::Ordering;

use serde_json::Value;

/// Replaces every numeric `_score` attribute anywhere in `value` with
/// `_pos`: the rank of that score among all distinct scores, descending.
pub(super) fn replace_score_with_pos(value: &mut Value) {
    let mut scores = Vec::new();
    collect_scores(value, &mut scores);
    if scores.is_empty() {
        return;
    }
    // generate.cjs:121 `Array.from(scores).sort((a, b) => b - a)` over a Set.
    scores.sort_by(|a, b| b.total_cmp(a));
    scores.dedup_by(|a, b| same(*a, *b));
    rank(value, &scores);
}

/// JavaScript `===` on numbers (a `Set` and `indexOf` use it; `-0 === 0`).
fn same(a: f64, b: f64) -> bool {
    a.partial_cmp(&b) == Some(Ordering::Equal)
}

fn collect_scores(value: &Value, scores: &mut Vec<f64>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect_scores(item, scores)),
        Value::Object(attributes) => {
            if let Some(score) = attributes.get("_score").and_then(Value::as_f64) {
                scores.push(score);
            }
            attributes
                .values()
                .for_each(|child| collect_scores(child, scores));
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn rank(value: &mut Value, scores: &[f64]) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| rank(item, scores)),
        Value::Object(attributes) => {
            if let Some(score) = attributes.get("_score").and_then(Value::as_f64) {
                // generate.cjs:124 `sortedScores.indexOf(entry._score) + 1`.
                let pos = scores
                    .iter()
                    .position(|s| same(*s, score))
                    .map_or(0, |i| i + 1);
                attributes.remove("_score");
                attributes.insert("_pos".to_owned(), Value::from(pos));
            }
            attributes
                .values_mut()
                .for_each(|child| rank(child, scores));
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::replace_score_with_pos;

    #[test]
    fn ranks_distinct_scores_descending() {
        let mut value = json!([
            {"_id": "a", "_score": 0.5},
            {"_id": "b", "_score": 2},
            {"_id": "c", "_score": 0.5},
            {"_id": "d", "_score": "not a number"},
            {"nested": {"_score": 0}},
        ]);
        replace_score_with_pos(&mut value);
        assert_eq!(
            value,
            json!([
                {"_id": "a", "_pos": 2},
                {"_id": "b", "_pos": 1},
                {"_id": "c", "_pos": 2},
                {"_id": "d", "_score": "not a number"},
                {"nested": {"_pos": 3}},
            ])
        );
    }

    #[test]
    fn leaves_unscored_values_alone() {
        let mut value = json!({"a": [1, {"b": null}]});
        replace_score_with_pos(&mut value);
        assert_eq!(value, json!({"a": [1, {"b": null}]}));
    }
}
