//! `sanity::` and `releases::` functions, and arity checking at parse time.

use std::sync::Arc;

use liberty_groq::{Error, MemorySource, SanityScope, ValidationKind, parse};
use serde_json::json;

use crate::harness::{Run, check, eval_in, source};

#[test]
fn sanity_project_and_dataset_come_from_the_context() {
    let empty = MemorySource::default();
    assert_eq!(eval_in("sanity::projectId()", &empty), json!(null));
    assert_eq!(eval_in("sanity::dataset()", &empty), json!(null));
    let mut scoped = Run::default();
    scoped.cx.sanity = Some(SanityScope {
        project_id: Arc::from("p1"),
        dataset: Arc::from("production"),
    });
    for (query, expected) in [
        ("sanity::projectId()", "p1"),
        ("sanity::dataset()", "production"),
        ("sanity::dataset(1, 2)", "production"),
    ] {
        assert_eq!(scoped.eval(query, &empty), json!(expected), "{query}");
    }
}

#[test]
fn version_functions_read_the_id_of_this() {
    // At the root `@` is null, so all three are null (groq-js `sanity.ts:28`).
    check(&[
        ("sanity::versionOf('a')", json!(null)),
        ("sanity::partOfRelease('r')", json!(null)),
        ("sanity::partOfVariant('v')", json!(null)),
    ]);
}

#[test]
fn part_of_variant_counts_documents_by_group_and_supports_legacy_field() {
    let docs = source(json!([
        {"_id": "book1", "_type": "book"},
        {
            "_id": "versions.scope1.book1",
            "_type": "book",
            "_system": {
                "group": {"_ref": "book1", "_weak": true},
                "variants": [{"_key": "alpha", "_ref": "_.variants.alpha"}]
            }
        },
        {
            "_id": "versions.scope2.book1",
            "_type": "book",
            "_system": {
                "group": {"_ref": "book1", "_weak": true},
                "bundleId": "drafts",
                "variants": [{"_key": "alpha", "_ref": "_.variants.alpha"}]
            }
        },
        {
            "_id": "versions.scope3.book2",
            "_type": "book",
            "_system": {
                "group": {"_ref": "book2", "_weak": true},
                "variant": {"_ref": "_.variants.beta"}
            }
        },
    ]));
    let query = r#"{
        "_.variants.alpha": count(array::unique(*[sanity::partOfVariant("alpha")]._system.group._ref)),
        "_.variants.beta": count(array::unique(*[sanity::partOfVariant("beta")]._system.group._ref)),
        "_.variants.gamma": count(array::unique(*[sanity::partOfVariant("gamma")]._system.group._ref))
    }"#;
    assert_eq!(
        eval_in(query, &docs),
        json!({
            "_.variants.alpha": 1,
            "_.variants.beta": 1,
            "_.variants.gamma": 0,
        })
    );
}

#[test]
fn releases_all_lists_release_documents() {
    let docs = source(json!([
        {"_id": "_.releases.r1", "_type": "system.release", "title": "R1"},
        {"_id": "a", "_type": "book"},
        {"_id": "r2", "_type": "system.release"},
        {"_id": "b"},
    ]));
    assert_eq!(
        eval_in("releases::all()", &docs),
        json!([
            {"_id": "_.releases.r1", "_type": "system.release", "title": "R1"},
            {"_id": "r2", "_type": "system.release"},
        ])
    );
    assert_eq!(
        eval_in("releases::all()", &MemorySource::default()),
        json!([])
    );
}

#[test]
fn arity_is_checked_when_parsing() {
    for query in [
        "releases::all(1)",
        "sanity::versionOf()",
        "sanity::versionOf('a', 'b')",
        "sanity::partOfRelease()",
        "sanity::partOfRelease('a', 'b')",
        "sanity::partOfVariant()",
        "sanity::partOfVariant('a', 'b')",
        "string::split('a')",
        "math::sum([1], 2)",
        "pt::text()",
    ] {
        match parse(query) {
            Err(Error::Validation {
                kind: ValidationKind::Arity { .. },
                ..
            }) => {}
            other => panic!("{query}: expected an arity error, got {other:?}"),
        }
    }
}
