//! `_createdAt`/`_updatedAt`: client values are RFC 3339 timestamps, and
//! a document's `_updatedAt` never goes back (write-path design H3).

use super::build::{delete_query, doc, mutation_error, patch};
use super::memory::{Memory, NOW_TEXT, now, plan};
use liberty_core::Timestamp;
use liberty_mutate::{
    Document, InvalidDocument, Mutation, MutationErrorKind, NewDocument, TimeField, TxnPlan,
};
use serde_json::json;

use crate::fixtures;

/// 2026-12-05T10:00:05.5Z: after the transaction's clock.
fn ahead() -> Timestamp {
    Timestamp::from_micros(1_796_464_805_500_000).unwrap()
}

/// `(id, _updatedAt text, updated_at)` per write.
fn times(plan: &TxnPlan) -> Vec<(String, String, Timestamp)> {
    plan.writes()
        .map(|w| {
            let text = w.after.unwrap().get("_updatedAt").unwrap();
            let text = text.as_str().unwrap().to_owned();
            (w.id.to_string(), text, w.updated_at)
        })
        .collect()
}

/// A document written by a node whose clock is ahead keeps a monotone
/// `_updatedAt`, whether the transaction names it or a query selects it;
/// one written before the clock gets the clock's time.
#[test]
fn updated_at_never_goes_back_for_documents_selected_by_id_or_query() {
    let mut memory = Memory::with(&[doc("a", "t"), doc("b", "t"), doc("c", "t")]);
    memory.updated(&["a", "b"], ahead());
    let mutations = [
        patch(json!({"id": "a", "set": {"n": 1}})),
        patch(json!({"query": "*[_type == $type]", "params": {"type": "t"}, "set": {"m": 1}})),
    ];
    let plan = plan(&mutations, &mut memory).unwrap();
    let next = ahead().after(ahead());
    assert_eq!(
        times(&plan),
        [
            ("a".to_owned(), "2026-12-05T10:00:05Z".to_owned(), next),
            ("b".to_owned(), "2026-12-05T10:00:05Z".to_owned(), next),
            ("c".to_owned(), NOW_TEXT.to_owned(), now()),
        ]
    );
}

/// A deleted document's write carries the time too (the store's
/// `updated_at` of the log entry).
#[test]
fn deleted_documents_are_timed_like_written_ones() {
    let mut memory = Memory::with(&[doc("a", "t")]);
    memory.updated(&["a"], ahead());
    let mutations = [delete_query("*[_type == $type]", &json!({"type": "t"}))];
    let plan = plan(&mutations, &mut memory).unwrap();
    let stamped: Vec<_> = plan.writes().map(|w| w.updated_at).collect();
    assert_eq!(stamped, [ahead().after(ahead())]);
}

#[test]
fn create_with_invalid_created_at_is_invalid_document() {
    let body = |field: &str, value: serde_json::Value| {
        fixtures::doc(&json!({"_id": "a", "_type": "t", field: value}))
    };
    let cases = [
        ("_createdAt", json!("yesterday"), TimeField::CreatedAt),
        ("_createdAt", json!(5), TimeField::CreatedAt),
        (
            "_updatedAt",
            json!("2020-13-01T00:00:00Z"),
            TimeField::UpdatedAt,
        ),
        ("_updatedAt", json!(null), TimeField::UpdatedAt),
    ];
    for (field, value, expected) in cases {
        let wanted = InvalidDocument::InvalidTimestamp(expected);
        let new = NewDocument::from_client(body(field, value.clone()));
        assert_eq!(new.err(), Some(wanted.clone()), "{field} {value}");
        let replace = Document::from_client(body(field, value.clone()));
        assert_eq!(replace.err(), Some(wanted), "{field} {value}");
        // A body the server derived from stored documents is not the
        // client's: its stored timestamps are never re-checked.
        assert!(Document::new(body(field, value.clone())).is_ok());
    }
    let valid = body("_createdAt", json!("2020-01-02T03:04:05.123+01:00"));
    assert!(NewDocument::from_client(valid).is_ok());
}

/// Whole documents, `_updatedAt` included: a client's create keeps the
/// timestamps it sent (D:mutate), a server-derived copy (an action's
/// publish) keeps its stored `_createdAt` and is stamped with the write's
/// time, even with a stale or old-format `_updatedAt` in the copy; both
/// through `create` and `createOrReplace` (type-changing for the copy).
#[test]
fn new_documents_keep_client_times_and_restamp_derived_copies() {
    let mut memory = Memory::with(&[doc("p", "old")]);
    let derived = |id: &str| {
        fixtures::doc(
            &json!({"_id": id, "_type": "t", "_createdAt": "2019-05-05 10:00",
            "_updatedAt": "2019-05-06T00:00:00Z", "_rev": "stale"}),
        )
    };
    let client = |id: &str| {
        json!({"_id": id, "_type": "t", "_createdAt": "2001-01-01T00:00:00Z",
        "_updatedAt": "2002-01-01T00:00:00Z"})
    };
    let mutations = [
        Mutation::Create(NewDocument::from(Document::new(derived("a")).unwrap())),
        Mutation::CreateOrReplace(Document::new(derived("p")).unwrap()),
        super::build::create(&client("c")),
        super::build::create_or_replace(&client("d")),
    ];
    let plan = plan(&mutations, &mut memory).unwrap();
    let after: Vec<_> = plan
        .writes()
        .map(|w| fixtures::json(w.after.unwrap()))
        .collect();
    let copy = |id: &str| {
        json!({"_id": id, "_type": "t", "_createdAt": "2019-05-05 10:00",
            "_updatedAt": NOW_TEXT, "_rev": "t1"})
    };
    let sent = |id: &str| {
        let mut sent = client(id);
        sent["_rev"] = json!("t1");
        sent
    };
    assert_eq!(after, [copy("a"), copy("p"), sent("c"), sent("d")]);
}

/// A patch that leaves no valid `_type` fails like a create without one.
#[test]
fn patch_removing_type_is_invalid_document() {
    let mut memory = Memory::with(&[doc("a", "t")]);
    for removal in [json!({"unset": ["_type"]}), json!({"set": {"_type": 1}})] {
        let mut raw = removal.clone();
        raw["id"] = json!("a");
        let mutations = [patch(json!({"id": "a", "set": {"n": 1}})), patch(raw)];
        let (index, id, kind) = mutation_error(plan(&mutations, &mut memory));
        assert_eq!((index, id.as_str()), (1, "a"), "{removal}");
        assert!(
            matches!(
                kind,
                MutationErrorKind::InvalidDocument(InvalidDocument::MissingType)
            ),
            "{kind:?}"
        );
    }
}
