//! Pure reference path extraction over a stored [`liberty_value::Value`]
//! document, matching the exact reference predicate evaluated in `scan.sql`.

use liberty_value::{Object, Value};

/// Maximum reference field paths extracted from a single referring document,
/// preventing unbounded allocation on documents with thousands of array refs.
pub(super) const MAX_PATHS_PER_DOCUMENT: usize = 64;

/// Maximum total reference field paths extracted across one incoming-references
/// response.
pub(super) const MAX_TOTAL_REFERENCE_PATHS: usize = 1_000;

/// Target document coordinates matched against reference objects.
#[derive(Debug, Clone, Copy)]
pub(super) struct ReferenceTarget<'a> {
    pub(super) project: &'a str,
    pub(super) dataset: &'a str,
    pub(super) document_id: &'a str,
}

/// Extracts up to `max_paths` Sanity field paths inside `doc` (excluding
/// top-level `_system`) whose object references `target`.
///
/// - When `is_internal` is `false` (sibling dataset): requires `_ref`,
///   `_dataset == target.dataset`, and `_projectId` absent or equal to
///   `target.project`.
/// - When `is_internal` is `true` (same dataset): matches internal references
///   (`_ref` without `_dataset`) as well as explicit cross-dataset references
///   pointing to the same `(project, dataset)`.
pub(super) fn extract_reference_paths(
    doc: &Value,
    target: &ReferenceTarget<'_>,
    is_internal: bool,
    max_paths: usize,
) -> Vec<String> {
    if max_paths == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let Some(root) = doc.as_object() else {
        return out;
    };
    for (key, value) in root.iter() {
        if out.len() >= max_paths {
            break;
        }
        if key.as_str() == "_system" {
            continue;
        }
        walk_value(
            value,
            key.as_str(),
            target,
            is_internal,
            max_paths,
            &mut out,
        );
    }
    out
}

fn walk_value(
    value: &Value,
    path: &str,
    target: &ReferenceTarget<'_>,
    is_internal: bool,
    max_paths: usize,
    out: &mut Vec<String>,
) {
    if out.len() >= max_paths {
        return;
    }
    match value {
        Value::Object(obj) => {
            if matches_target(obj, target, is_internal) {
                out.push(path.to_owned());
                return;
            }
            for (key, child) in obj.iter() {
                if out.len() >= max_paths {
                    return;
                }
                let next = format!("{path}.{}", key.as_str());
                walk_value(child, &next, target, is_internal, max_paths, out);
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                if out.len() >= max_paths {
                    return;
                }
                let segment = match item
                    .as_object()
                    .and_then(|o| o.get("_key"))
                    .and_then(Value::as_str)
                {
                    Some(key) => format!(r#"{path}[_key=="{key}"]"#),
                    None => format!("{path}[{idx}]"),
                };
                walk_value(item, &segment, target, is_internal, max_paths, out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn matches_target(obj: &Object, target: &ReferenceTarget<'_>, is_internal: bool) -> bool {
    if obj.get("_ref").and_then(Value::as_str) != Some(target.document_id) {
        return false;
    }
    let project_matches = match obj.get("_projectId") {
        None => true,
        Some(val) => val.as_str() == Some(target.project),
    };
    match obj.get("_dataset") {
        Some(val) => val.as_str() == Some(target.dataset) && project_matches,
        None => is_internal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Value {
        Value::from_slice(raw.as_bytes()).unwrap()
    }

    #[test]
    fn extracts_cross_dataset_and_internal_paths_excluding_system() {
        let target = ReferenceTarget {
            project: "p1",
            dataset: "d1",
            document_id: "target-1",
        };
        let doc = parse(
            r#"{
                "_id": "ref-doc",
                "_type": "post",
                "_system": {"group": {"_ref": "target-1"}},
                "author": {"_type": "reference", "_ref": "target-1"},
                "cross": {"_type": "crossDatasetReference", "_ref": "target-1", "_dataset": "d1", "_projectId": "p1"},
                "crossNoProject": {"_type": "crossDatasetReference", "_ref": "target-1", "_dataset": "d1"},
                "wrongProject": {"_type": "crossDatasetReference", "_ref": "target-1", "_dataset": "d1", "_projectId": "other"},
                "wrongDataset": {"_type": "crossDatasetReference", "_ref": "target-1", "_dataset": "d2", "_projectId": "p1"},
                "items": [
                    {"_key": "k1", "_type": "crossDatasetReference", "_ref": "target-1", "_dataset": "d1"},
                    {"_type": "reference", "_ref": "target-1"},
                    {"_key": "k2", "nested": {"_type": "crossDatasetReference", "_ref": "target-1", "_dataset": "d1"}}
                ]
            }"#,
        );

        let cross_paths = extract_reference_paths(&doc, &target, false, MAX_PATHS_PER_DOCUMENT);
        assert_eq!(
            cross_paths,
            vec![
                "cross",
                "crossNoProject",
                r#"items[_key=="k1"]"#,
                r#"items[_key=="k2"].nested"#,
            ]
        );

        let internal_paths = extract_reference_paths(&doc, &target, true, MAX_PATHS_PER_DOCUMENT);
        assert_eq!(
            internal_paths,
            vec![
                "author",
                "cross",
                "crossNoProject",
                r#"items[_key=="k1"]"#,
                "items[1]",
                r#"items[_key=="k2"].nested"#,
            ]
        );
    }

    #[test]
    fn caps_extracted_paths_at_max_paths_and_zero() {
        let target = ReferenceTarget {
            project: "p1",
            dataset: "d1",
            document_id: "target-1",
        };
        let items: Vec<String> = (0..120)
            .map(|i| format!(r#"{{"_key":"k{i}","_type":"reference","_ref":"target-1"}}"#))
            .collect();
        let raw = format!(
            r#"{{"_id":"big","_type":"post","items":[{}]}}"#,
            items.join(",")
        );
        let doc = parse(&raw);

        assert_eq!(
            extract_reference_paths(&doc, &target, true, 0),
            Vec::<String>::new()
        );
        let capped = extract_reference_paths(&doc, &target, true, MAX_PATHS_PER_DOCUMENT);
        assert_eq!(capped.len(), MAX_PATHS_PER_DOCUMENT);
        assert_eq!(capped[0], r#"items[_key=="k0"]"#);
        assert_eq!(capped[MAX_PATHS_PER_DOCUMENT - 1], r#"items[_key=="k63"]"#);
    }
}
