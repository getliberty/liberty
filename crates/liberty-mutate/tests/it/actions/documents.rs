//! Document actions, one test per WP §5.3 rule.

use liberty_mutate::{Action, ActionErrorKind, DeleteHistory, IfExists, Mutation};
use serde_json::json;

use crate::actions::lake::{
    Lake, delete, document, edit, failure, id, publish, rev, unpublish, written,
};

#[test]
fn edit_copies_published_into_missing_draft() {
    let mut lake = Lake::new(&[json!({"_id": "a", "_type": "post", "title": "Hi", "n": 1})]);
    let mutations = lake
        .act(&[edit("drafts.a", &json!({"set": {"title": "Hello"}}))])
        .unwrap();
    assert!(matches!(
        mutations.mutations(),
        [Mutation::Create(_), Mutation::Patch(_)]
    ));
    assert_eq!(
        lake.doc("drafts.a"),
        Some(written(
            json!({"_id": "drafts.a", "_type": "post", "title": "Hello", "n": 1})
        ))
    );
    assert_eq!(lake.doc("a").unwrap()["title"], "Hi");
}

#[test]
fn edit_on_version_id_patches_version() {
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "post", "title": "Hi"}),
        json!({"_id": "versions.r1.a", "_type": "post", "title": "Release"}),
    ]);
    let mutations = lake
        .act(&[edit("versions.r1.a", &json!({"set": {"title": "R"}}))])
        .unwrap();
    assert!(matches!(mutations.mutations(), [Mutation::Patch(_)]));
    assert_eq!(lake.doc("versions.r1.a").unwrap()["title"], "R");
    assert_eq!(lake.doc("drafts.a"), None);
}

#[test]
fn edit_guard_still_produces_a_write() {
    let mut lake = Lake::new(&[json!({"_id": "drafts.a", "_type": "post"})]);
    let guard = edit(
        "drafts.a",
        &json!({"unset": ["_empty_action_guard_pseudo_field_"]}),
    );
    let mutations = lake.act(&[guard]).unwrap();
    assert!(matches!(mutations.mutations(), [Mutation::Patch(_)]));
    assert_eq!(lake.rev("drafts.a").as_deref(), Some("txn1"));
}

#[test]
fn edit_without_draft_or_published_is_not_found() {
    let (index, kind) =
        failure(Lake::default().act(&[edit("drafts.a", &json!({"set": {"x": 1}}))]));
    assert_eq!(index, 0);
    // The hosted API names the published id (oracle `document-actions`).
    assert!(matches!(kind, ActionErrorKind::NotFound { id } if id == self::id("a")));
}

#[test]
fn create_if_exists_fail_is_409_ignore_is_noop() {
    let create = |if_exists| Action::Create {
        published: id("a"),
        document: document(&json!({"_id": "drafts.a", "_type": "post", "v": 2})),
        if_exists,
    };
    let mut lake = Lake::new(&[json!({"_id": "drafts.a", "_type": "post", "v": 1})]);
    let (_, kind) = failure(lake.act(&[create(IfExists::Fail)]));
    assert!(matches!(kind, ActionErrorKind::AlreadyExists { .. }));
    assert!(
        lake.act(&[create(IfExists::Ignore)])
            .unwrap()
            .mutations()
            .is_empty()
    );
    assert_eq!(lake.doc("drafts.a").unwrap()["v"], 1);

    let mut empty = Lake::default();
    empty.act(&[create(IfExists::Fail)]).unwrap();
    assert_eq!(empty.doc("drafts.a").unwrap()["v"], 2);
}

#[test]
fn publish_replaces_published_and_deletes_draft() {
    let draft = json!({"_id": "drafts.a", "_type": "post", "_createdAt": "2020-01-01T00:00:00Z", "title": "New"});
    let published = json!({"_id": "a", "_type": "post", "_createdAt": "2019-01-01T00:00:00Z"});
    for (docs, created_at) in [
        (vec![draft.clone(), published], "2019-01-01T00:00:00Z"),
        (vec![draft], "2020-01-01T00:00:00Z"),
    ] {
        let mut lake = Lake::new(&docs);
        lake.act(&[publish("drafts.a")]).unwrap();
        assert_eq!(
            lake.doc("a"),
            Some(written(
                json!({"_id": "a", "_type": "post", "title": "New"})
            ))
        );
        assert_eq!(lake.ids(), ["a"]);
        assert_eq!(
            lake.stamped("a", "_createdAt"),
            Some(json!(created_at)),
            "an existing published document keeps its own"
        );
    }
}

#[test]
fn publish_checks_if_draft_and_if_published_revision() {
    let docs = [
        json!({"_id": "a", "_type": "t"}),
        json!({"_id": "drafts.a", "_type": "t"}),
    ];
    let with = |if_draft: Option<&str>, if_published: Option<&str>| Action::Publish {
        source: id("drafts.a"),
        published: id("a"),
        if_source_revision: if_draft.map(rev),
        if_published_revision: if_published.map(rev),
    };
    for (if_draft, if_published, mismatched) in [
        (Some("other"), None, "drafts.a"),
        (None, Some("other"), "a"),
        (Some("r0"), Some("other"), "a"),
    ] {
        let (_, kind) = failure(Lake::new(&docs).act(&[with(if_draft, if_published)]));
        assert!(
            matches!(&kind, ActionErrorKind::RevisionMismatch { id, .. } if *id == self::id(mismatched)),
            "{if_draft:?} {if_published:?}: {kind:?}"
        );
    }
    Lake::new(&docs)
        .act(&[with(Some("r0"), Some("r0"))])
        .unwrap();
    let (_, kind) = failure(Lake::new(&docs[1..]).act(&[with(None, Some("r0"))]));
    assert!(
        matches!(kind, ActionErrorKind::RevisionMismatch { .. }),
        "no published document"
    );
}

#[test]
fn publish_from_version() {
    let mut lake = Lake::new(&[json!({
        "_id": "versions.r1.a", "_type": "post", "title": "R", "_system": {"bundleId": "r1"}
    })]);
    lake.act(&[publish("versions.r1.a")]).unwrap();
    assert_eq!(
        lake.doc("a"),
        Some(written(json!({"_id": "a", "_type": "post", "title": "R"})))
    );
    assert_eq!(lake.ids(), ["a"]);
}

#[test]
fn publish_of_a_missing_draft_is_not_found() {
    let mut lake = Lake::new(&[json!({"_id": "a", "_type": "t"})]);
    let (_, kind) = failure(lake.act(&[publish("drafts.a")]));
    assert!(matches!(kind, ActionErrorKind::NotFound { id } if id == self::id("drafts.a")));
}

/// Reference-oracle case `action-publish-strengthen`.
#[test]
fn publish_strengthens_marked_references() {
    let marker = json!({"type": "person"});
    let mut lake = Lake::new(&[json!({"_id": "drafts.a", "_type": "post",
        "author": {"_ref": "p", "_weak": true, "_strengthenOnPublish": marker},
        "keepWeak": {"_ref": "q", "_weak": true, "_strengthenOnPublish": {"type": "person", "weak": true}},
        "list": [{"_key": "k", "_ref": "p", "_weak": true, "_strengthenOnPublish": marker}],
        "plain": {"_ref": "r", "_weak": true},
        "deep": {"x": [{"_ref": "s", "_weak": true, "_strengthenOnPublish": false}]}
    })]);
    lake.act(&[publish("drafts.a")]).unwrap();
    assert_eq!(
        lake.doc("a"),
        Some(written(json!({"_id": "a", "_type": "post",
            "author": {"_ref": "p"},
            "keepWeak": {"_ref": "q", "_weak": true},
            "list": [{"_key": "k", "_ref": "p"}],
            "plain": {"_ref": "r", "_weak": true},
            "deep": {"x": [{"_ref": "s", "_weak": true, "_strengthenOnPublish": false}]}
        })))
    );
}

#[test]
fn unpublish_creates_draft_when_missing_and_deletes_published() {
    let mut lake = Lake::new(&[json!({"_id": "a", "_type": "post", "title": "Live"})]);
    lake.act(&[unpublish("drafts.a")]).unwrap();
    assert_eq!(lake.ids(), ["drafts.a"]);
    assert_eq!(
        lake.doc("drafts.a"),
        Some(written(
            json!({"_id": "drafts.a", "_type": "post", "title": "Live"})
        ))
    );

    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "post", "title": "Live"}),
        json!({"_id": "drafts.a", "_type": "post", "title": "Draft"}),
    ]);
    lake.act(&[unpublish("drafts.a")]).unwrap();
    assert_eq!(lake.ids(), ["drafts.a"]);
    assert_eq!(lake.doc("drafts.a").unwrap()["title"], "Draft");
    let (_, kind) = failure(lake.act(&[unpublish("drafts.a")]));
    assert!(matches!(kind, ActionErrorKind::NotFound { id } if id == self::id("a")));
}

#[test]
fn discard_missing_draft_is_error() {
    let discard = Action::Discard {
        target: id("drafts.a"),
        history: DeleteHistory::Keep,
        if_revision: None,
    };
    let (_, kind) = failure(
        Lake::new(&[json!({"_id": "a", "_type": "t"})]).act(std::slice::from_ref(&discard)),
    );
    assert!(matches!(kind, ActionErrorKind::NotFound { .. }));
    let mut lake = Lake::new(&[json!({"_id": "drafts.a", "_type": "t"})]);
    lake.act(&[discard]).unwrap();
    assert_eq!(lake.ids(), Vec::<String>::new());
}

#[test]
fn delete_with_unlisted_draft_is_409() {
    let docs = [
        json!({"_id": "a", "_type": "t"}),
        json!({"_id": "drafts.a", "_type": "t"}),
        json!({"_id": "versions.r1.a", "_type": "t"}),
        json!({"_id": "versions.r1.ab", "_type": "t"}),
    ];
    for (include, unlisted) in [(&[][..], "drafts.a"), (&["drafts.a"][..], "versions.r1.a")] {
        let (_, kind) = failure(Lake::new(&docs).act(&[delete("a", include)]));
        assert!(
            matches!(&kind, ActionErrorKind::UnlistedDraft { id } if *id == self::id(unlisted)),
            "{include:?}: {kind:?}"
        );
    }
}

#[test]
fn delete_removes_published_and_listed_drafts() {
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "t"}),
        json!({"_id": "drafts.a", "_type": "t"}),
        json!({"_id": "versions.r1.a", "_type": "t"}),
        json!({"_id": "b", "_type": "t"}),
    ]);
    lake.act(&[delete("a", &["drafts.a", "versions.r1.a", "versions.r2.a"])])
        .unwrap();
    assert_eq!(lake.ids(), ["b"]);
    assert_eq!(
        (lake.listings, lake.reads.len()),
        (1, 0),
        "a delete lists its family and reads no body"
    );
}

#[test]
fn delete_without_published_is_not_found() {
    // A listed draft still there: refused, naming the published id; the
    // draft stays (FOR HUMAN REVIEW: data-loss guard).
    let mut lake = Lake::new(&[json!({"_id": "drafts.a", "_type": "t"})]);
    let (_, kind) = failure(lake.act(&[delete("a", &["drafts.a"])]));
    assert!(matches!(kind, ActionErrorKind::NotFound { id } if id == self::id("a")));
    assert!(lake.doc("drafts.a").is_some());
}

#[test]
fn delete_of_nothing_is_a_no_op() {
    // Neither the published document nor a listed draft exists: nothing to
    // delete, no error (oracle `document-actions`: 200 `{}`).
    let nothing = Lake::default().act(&[delete("a", &["drafts.a"])]).unwrap();
    assert!(nothing.mutations().is_empty());
}

#[test]
fn replace_draft_replaces_whole() {
    let replace = Action::ReplaceDraft {
        published: id("a"),
        document: document(&json!({"_id": "drafts.a", "_type": "post", "only": true})),
    };
    let mut lake = Lake::new(&[json!({"_id": "drafts.a", "_type": "post", "title": "x", "n": 1})]);
    lake.act(std::slice::from_ref(&replace)).unwrap();
    assert_eq!(
        lake.doc("drafts.a"),
        Some(written(
            json!({"_id": "drafts.a", "_type": "post", "only": true})
        ))
    );
    let mut published = Lake::new(&[json!({"_id": "a", "_type": "post"})]);
    published.act(std::slice::from_ref(&replace)).unwrap();
    assert_eq!(published.doc("drafts.a").unwrap()["only"], true);
    let (_, kind) = failure(Lake::default().act(&[replace]));
    assert!(matches!(kind, ActionErrorKind::NotFound { .. }));
}
