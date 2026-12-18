//! The document shapes of the M6-O1 brief, one test each: the corpus
//! holds each, so a recording of it answers for each.

use std::collections::BTreeSet;

use liberty_core::DocumentVariant;
use serde_json::Value;

use super::corpus::{DOCUMENT_FILES, Role};
use crate::oracle::corpus_assets::BIG_DOCUMENT_PADDING_BYTES;

use super::tests::{all_values, corpus, depth, document, ids, read, roles};

#[test]
fn corpus_covers_deep_objects() {
    let deepest = corpus()
        .documents
        .iter()
        .map(|d| depth(&Value::Object(d.fields.clone())))
        .max();
    assert!(
        deepest >= Some(16),
        "no document nests 16 levels deep: {deepest:?}"
    );
}

#[test]
fn corpus_covers_arrays_of_keyed_objects() {
    let corpus = corpus();
    let keyed = all_values(&corpus).into_iter().any(|value| {
        value.as_array().is_some_and(|items| {
            items.len() > 1
                && items
                    .iter()
                    .all(|item| item.get("_key").is_some_and(Value::is_string))
        })
    });
    assert!(keyed, "no array of objects with `_key`");
}

#[test]
fn corpus_covers_portable_text_with_marks_and_annotations() {
    let corpus = corpus();
    let covered = all_values(&corpus).into_iter().any(|block| {
        let annotations: BTreeSet<&str> = block
            .get("markDefs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|def| def.get("_key").and_then(Value::as_str))
            .collect();
        let marks: Vec<&str> = block
            .get("children")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|span| span.get("marks").and_then(Value::as_array))
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        block.get("_type").and_then(Value::as_str) == Some("block")
            && marks.iter().any(|mark| annotations.contains(mark))
            && marks.iter().any(|mark| !annotations.contains(mark))
    });
    assert!(covered, "no block with a decorator mark and an annotation");
}

#[test]
fn corpus_covers_numbers_at_the_js_safe_integer_edges() {
    let corpus = corpus();
    let numbers: Vec<&serde_json::Number> = all_values(&corpus)
        .into_iter()
        .filter_map(Value::as_number)
        .collect();
    let max_safe = 9_007_199_254_740_991_i64;
    for edge in [max_safe, -max_safe] {
        assert!(
            numbers.iter().any(|n| n.as_i64() == Some(edge)),
            "no {edge}"
        );
    }
    assert!(
        numbers
            .iter()
            .any(|n| n.as_u64().is_some_and(|n| n > max_safe.unsigned_abs())),
        "no integer beyond the safe range"
    );
    assert!(numbers.iter().any(|n| n.is_f64()), "no fractional number");
}

#[test]
fn corpus_covers_unicode() {
    let corpus = corpus();
    let texts: Vec<&str> = all_values(&corpus)
        .into_iter()
        .filter_map(Value::as_str)
        .collect();
    let has = |test: fn(char) -> bool| texts.iter().any(|text| text.chars().any(test));
    assert!(
        has(|c| u32::from(c) > 0xFFFF),
        "no character outside the BMP"
    );
    assert!(
        has(|c| ('\u{0300}'..='\u{036F}').contains(&c)),
        "no combining mark"
    );
    assert!(
        has(|c| ('\u{0590}'..='\u{08FF}').contains(&c)),
        "no right-to-left script"
    );
    assert!(
        has(|c| c == '\u{2028}'),
        "no line separator (JSON-valid, JS-hostile)"
    );
}

#[test]
fn corpus_covers_a_document_near_the_size_cap() {
    let longest = DOCUMENT_FILES
        .iter()
        .flat_map(|file| {
            let text = String::from_utf8(read(file)).expect("UTF-8");
            text.lines().map(str::len).collect::<Vec<_>>()
        })
        .max();
    assert!(
        longest > Some(BIG_DOCUMENT_PADDING_BYTES),
        "no document is longer than its padding: {longest:?}"
    );
}

#[test]
fn corpus_covers_drafts_with_and_without_a_published_document() {
    let corpus = corpus();
    let roles = roles(&corpus);
    let drafts: Vec<&str> = roles
        .iter()
        .filter(|(_, role)| *role == Role::Content(DocumentVariant::Draft))
        .map(|(id, _)| id.trim_start_matches("drafts."))
        .collect();
    let published: BTreeSet<&str> = roles
        .iter()
        .filter(|(_, role)| *role == Role::Content(DocumentVariant::Published))
        .map(|(id, _)| *id)
        .collect();
    assert!(
        drafts.iter().any(|base| published.contains(base)),
        "no draft of a published document"
    );
    assert!(
        drafts.iter().any(|base| !published.contains(base)),
        "no draft-only document"
    );
}

#[test]
fn corpus_covers_versions_in_two_releases_in_two_states() {
    let corpus = corpus();
    let roles = roles(&corpus);
    let mut states = BTreeSet::new();
    for (id, role) in &roles {
        let Role::Release(release) = role else {
            continue;
        };
        let state = document(&corpus, id).get("state").and_then(Value::as_str);
        let versions = roles
            .iter()
            .any(|(_, role)| *role == Role::Content(DocumentVariant::Version(release.clone())));
        assert!(versions, "release {release} holds no version");
        states.insert(state.expect("a release state"));
    }
    assert!(
        states.len() >= 2,
        "the releases are in fewer than two states: {states:?}"
    );
}

#[test]
fn corpus_covers_a_variant_definition() {
    assert!(
        roles(&corpus())
            .iter()
            .any(|(_, role)| matches!(role, Role::Variant(_))),
        "no `_.variants.*` definition"
    );
}

#[test]
fn corpus_covers_system_documents() {
    let corpus = corpus();
    let system: BTreeSet<&str> = ids(&corpus)
        .into_iter()
        .filter_map(|id| id.strip_prefix("_.")?.split('.').next())
        .collect();
    assert_eq!(
        system,
        BTreeSet::from(["releases", "variants"]),
        "the `_.` documents"
    );
}

#[test]
fn corpus_covers_strong_weak_and_cross_dataset_references() {
    let corpus = corpus();
    let ids: BTreeSet<&str> = ids(&corpus).into_iter().collect();
    let references: Vec<&Value> = all_values(&corpus)
        .into_iter()
        .filter(|value| value.get("_ref").is_some())
        .collect();
    let strong = references
        .iter()
        .any(|r| r.get("_weak").is_none() && r["_ref"].as_str().is_some_and(|id| ids.contains(id)));
    let weak = references
        .iter()
        .any(|r| r.get("_weak") == Some(&Value::Bool(true)));
    let cross = references
        .iter()
        .any(|r| r.get("_dataset").is_some() && r.get("_projectId").is_some());
    assert!(
        strong && weak && cross,
        "strong {strong}, weak {weak}, cross-dataset {cross}"
    );
}
