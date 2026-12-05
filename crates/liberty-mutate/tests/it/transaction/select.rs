//! `delete` and `patch`: missing documents, `ifRevisionID` and query
//! selections.

use super::build::{create, delete, doc, mutation_error, patch, results, writes};
use super::memory::{Memory, plan};
use liberty_mutate::{MutationErrorKind, Operation};
use serde_json::json;

#[test]
fn delete_missing_succeeds() {
    let mut memory = Memory::default();
    let mutations = [delete("missing", None)];
    let plan = plan(&mutations, &mut memory).unwrap();
    assert_eq!(writes(&plan), []);
    assert_eq!(results(&plan), [("missing".to_owned(), Operation::Delete)]);
}

#[test]
fn patch_missing_document_is_not_found() {
    let mut memory = Memory::default();
    let mutations = [patch(
        json!({"id": "missing", "ifRevisionID": "r0", "set": {"a": 1}}),
    )];
    let (index, id, kind) = mutation_error(plan(&mutations, &mut memory));
    assert_eq!((index, id.as_str()), (0, "missing"));
    assert!(matches!(kind, MutationErrorKind::NotFound), "{kind:?}");
}

/// The revision is the stored one until the transaction writes the
/// document, then the transaction's own.
#[test]
fn patch_if_revision_mismatch_is_revision_mismatch() {
    let mut memory = Memory::with(&[doc("a", "t")]);
    let guarded = |rev: &str| patch(json!({"id": "a", "ifRevisionID": rev, "set": {"n": 1}}));
    assert!(plan(&[guarded("r0"), guarded("t1")], &mut memory).is_ok());
    let (index, id, kind) = mutation_error(plan(&[guarded("r0"), guarded("r0")], &mut memory));
    assert_eq!((index, id.as_str()), (1, "a"));
    assert!(
        matches!(kind, MutationErrorKind::RevisionMismatch(_)),
        "{kind:?}"
    );
    let (index, _, kind) = mutation_error(plan(&[delete("a", Some("other"))], &mut memory));
    assert_eq!(index, 0);
    assert!(
        matches!(kind, MutationErrorKind::RevisionMismatch(_)),
        "{kind:?}"
    );
}

/// A query selection sees the transaction so far: the document created
/// by the first mutation is patched, the one deleted is not.
#[test]
fn patch_by_query_patches_every_selected_document() {
    let mut memory = Memory::with(&[doc("a", "t"), doc("b", "t"), doc("c", "u")]);
    let mutations = [
        create(&json!({"_id": "d", "_type": "t"})),
        delete("b", None),
        patch(json!({"query": "*[_type == $type]", "params": {"type": "t"}, "set": {"hit": true}})),
    ];
    let plan = plan(&mutations, &mut memory).unwrap();
    let hits: Vec<_> = plan
        .results()
        .skip(2)
        .map(|r| (r.id.to_string(), r.operation))
        .collect();
    assert_eq!(
        hits,
        ["a", "d"].map(|id| (id.to_owned(), Operation::Update))
    );
    for (id, after) in writes(&plan) {
        let hit = after.map(|a| a["hit"].clone());
        assert_eq!(hit, (id != "b").then(|| json!(true)), "{id}");
    }
}
