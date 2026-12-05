//! Requests of several actions: one transaction, each action seeing the
//! ones before it, errors naming the failing action, each document read once.

use liberty_mutate::{
    Action, ActionErrorKind, DocumentFamily, IfExists, InvalidDocument, MutationErrorKind,
    action_families,
};
use serde_json::json;

use crate::actions::lake::{Lake, delete, document, edit, failure, id, publish, rev, written};

#[test]
fn errors_carry_action_index() {
    let mut lake = Lake::new(&[json!({"_id": "drafts.a", "_type": "t"})]);
    let actions = [
        edit("drafts.a", &json!({"set": {"x": 1}})),
        edit("drafts.a", &json!({"set": {"x": 2}})),
        publish("drafts.b"),
    ];
    assert_eq!(failure(lake.act(&actions)).0, 2);
    assert_eq!(
        lake.rev("drafts.a").as_deref(),
        Some("r0"),
        "a failed request writes nothing"
    );
    let bad_text = edit("drafts.a", &json!({"diffMatchPatch": {"s": "not a patch"}}));
    let (index, kind) = failure(lake.act(&[edit("drafts.a", &json!({})), bad_text]));
    assert_eq!(index, 1);
    assert!(matches!(kind, ActionErrorKind::Patch(_)));
}

/// A patch that cannot be applied fails the action that sent it: in the
/// expansion when a later action reads the patched document, else in the
/// transaction engine, whose mutation index maps back to the action.
#[test]
fn a_patch_that_cannot_apply_names_its_own_action() {
    let docs = [
        json!({"_id": "drafts.a", "_type": "t"}),
        json!({"_id": "b", "_type": "t"}),
    ];
    let unappliable = || {
        edit(
            "drafts.a",
            &json!({"diffMatchPatch": {"missing": "@@ -1 +1 @@\n-a\n+b\n"}}),
        )
    };
    let (index, kind) = failure(Lake::new(&docs).act(&[unappliable(), publish("drafts.a")]));
    assert_eq!(index, 0);
    assert!(matches!(kind, ActionErrorKind::Patch(_)));
    let actions = [edit("drafts.b", &json!({"set": {"x": 1}})), unappliable()];
    let (index, kind) = failure(Lake::new(&docs).act(&actions));
    assert_eq!(index, 1, "mutations 0 and 1 are action 0's copy and patch");
    assert!(
        matches!(&kind, ActionErrorKind::Mutation(error) if matches!(error.kind, MutationErrorKind::Patch(_))),
        "{kind:?}"
    );
}

#[test]
fn every_mutation_maps_to_the_action_that_produced_it() {
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "t"}),
        json!({"_id": "drafts.b", "_type": "t"}),
    ]);
    let ignored = Action::Create {
        published: id("b"),
        document: document(&json!({"_id": "drafts.b", "_type": "t"})),
        if_exists: IfExists::Ignore,
    };
    let actions = [
        edit("drafts.a", &json!({})),
        ignored,
        publish("drafts.b"),
        edit("drafts.b", &json!({})),
    ];
    let expansion = lake.act(&actions).unwrap();
    let origins: Vec<Option<usize>> = (0..=expansion.mutations().len())
        .map(|m| expansion.action_of(m))
        .collect();
    assert_eq!(
        origins,
        [Some(0), Some(0), Some(2), Some(2), Some(3), Some(3), None]
    );
}

/// Studio commits a new document's `create` and its first edits as one
/// request.
#[test]
fn create_then_edit_in_one_request() {
    let mut lake = Lake::default();
    let create = Action::Create {
        published: id("a"),
        document: document(&json!({"_id": "drafts.a", "_type": "post"})),
        if_exists: IfExists::Fail,
    };
    let actions = [
        create,
        edit("drafts.a", &json!({"set": {"t": "H"}})),
        edit("drafts.a", &json!({"set": {"t": "Hi"}})),
    ];
    lake.act(&actions).unwrap();
    assert_eq!(
        lake.doc("drafts.a"),
        Some(written(
            json!({"_id": "drafts.a", "_type": "post", "t": "Hi"})
        ))
    );
    let mut reads = lake.reads.clone();
    reads.sort();
    assert_eq!(reads, ["a", "drafts.a"], "each id named, once");
    assert_eq!(lake.listings, 0);
}

#[test]
fn publish_after_edit_in_one_request_publishes_the_edit() {
    let mut lake = Lake::new(&[json!({"_id": "a", "_type": "post", "t": "Old"})]);
    lake.act(&[
        edit("drafts.a", &json!({"set": {"t": "New"}})),
        publish("drafts.a"),
    ])
    .unwrap();
    assert_eq!(lake.ids(), ["a"]);
    assert_eq!(lake.doc("a").unwrap()["t"], "New");

    let locked = |expected: &str| Action::Publish {
        source: id("drafts.a"),
        published: id("a"),
        if_source_revision: Some(rev(expected)),
        if_published_revision: None,
    };
    let (_, kind) = failure(lake.act(&[
        edit("drafts.a", &json!({"set": {"t": "X"}})),
        locked("txn1"),
    ]));
    assert!(
        matches!(kind, ActionErrorKind::RevisionMismatch { .. }),
        "{kind:?}"
    );
    lake.act(&[
        edit("drafts.a", &json!({"set": {"t": "Newer"}})),
        locked("txn3"),
    ])
    .unwrap();
    assert_eq!(
        lake.doc("a").unwrap()["t"],
        "Newer",
        "a revision written in the request is its id"
    );
}

#[test]
fn delete_sees_drafts_created_earlier_in_the_request() {
    let docs = [json!({"_id": "a", "_type": "t"})];
    let create_version = Action::Create {
        published: id("a"),
        document: document(&json!({"_id": "versions.r1.a", "_type": "t"})),
        if_exists: IfExists::Fail,
    };
    let (index, kind) = failure(Lake::new(&docs).act(&[create_version.clone(), delete("a", &[])]));
    assert_eq!(index, 1);
    assert!(
        matches!(kind, ActionErrorKind::UnlistedDraft { id } if id == self::id("versions.r1.a"))
    );
    let mut lake = Lake::new(&docs);
    lake.act(&[create_version, delete("a", &["versions.r1.a"])])
        .unwrap();
    assert_eq!(lake.ids(), Vec::<String>::new());
}

#[test]
fn every_document_is_read_at_most_once() {
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "t"}),
        json!({"_id": "drafts.b", "_type": "t"}),
        json!({"_id": "c", "_type": "t"}),
    ]);
    let actions = [
        edit("drafts.a", &json!({"set": {"x": 1}})),
        publish("drafts.b"),
        edit("drafts.b", &json!({"set": {"x": 1}})),
        delete("c", &[]),
    ];
    lake.act(&actions).unwrap();
    let mut reads = lake.reads.clone();
    reads.sort();
    assert_eq!(
        reads,
        ["a", "b", "drafts.a", "drafts.b"],
        "{:?}",
        lake.reads
    );
    assert_eq!(lake.listings, 1, "one listing for the delete's family");
    assert_eq!(lake.ids(), ["a", "b", "drafts.a", "drafts.b"]);
}

#[test]
fn a_listed_family_needs_no_reads() {
    let mut lake = Lake::new(&[json!({"_id": "c", "_type": "t"})]);
    let create = Action::Create {
        published: id("c"),
        document: document(&json!({"_id": "drafts.c", "_type": "t"})),
        if_exists: IfExists::Fail,
    };
    let (index, kind) = failure(lake.act(&[create, delete("c", &[])]));
    assert_eq!(index, 1, "the draft created first is unlisted");
    assert!(matches!(kind, ActionErrorKind::UnlistedDraft { .. }));
    assert_eq!(lake.listings, 1);
    assert_eq!(
        lake.reads,
        Vec::<String>::new(),
        "the listing says which ids exist"
    );
}

/// A base id may contain dots: `drafts.a.b` is the draft of `a.b`, not a
/// member of family `a`.
#[test]
fn dotted_base_ids_are_their_own_family() {
    let actions = [edit("drafts.a.b", &json!({})), delete("a", &[])];
    let families = action_families(&actions);
    let bases: Vec<&str> = families.iter().map(DocumentFamily::base).collect();
    assert_eq!(bases, ["a", "a.b"]);
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "t"}),
        json!({"_id": "drafts.a.b", "_type": "t"}),
    ]);
    lake.act(&[delete("a", &[])]).unwrap();
    assert_eq!(lake.ids(), ["drafts.a.b"]);
}

/// A patched body follows the engine's rules wherever it is applied: an
/// edit that removes `_type` fails the edit, also when a later action of
/// the request reads the body first.
#[test]
fn an_edit_that_removes_the_type_names_its_own_action() {
    let docs = [json!({"_id": "drafts.a", "_type": "t"})];
    let untyped = || edit("drafts.a", &json!({"unset": ["_type"]}));
    let (index, kind) = failure(Lake::new(&docs).act(&[untyped(), publish("drafts.a")]));
    assert_eq!(index, 0);
    assert!(
        matches!(
            kind,
            ActionErrorKind::InvalidDocument(InvalidDocument::MissingType)
        ),
        "{kind:?}"
    );
    let (index, kind) = failure(Lake::new(&docs).act(&[untyped()]));
    assert_eq!(index, 0, "the engine charges the same action");
    assert!(
        matches!(&kind, ActionErrorKind::Mutation(error)
            if matches!(error.kind, MutationErrorKind::InvalidDocument(InvalidDocument::MissingType))),
        "{kind:?}"
    );
}
