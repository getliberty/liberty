//! Version actions, the id rules, the two spellings, release actions and
//! the lock set.

use liberty_mutate::{
    Action, ActionErrorKind, DeleteHistory, DocumentFamily, VersionAction, VersionCreate,
    action_families,
};
use serde_json::json;

use crate::actions::lake::{
    Lake, delete, document, edit, failure, id, publish, rev, unpublish, written,
};

#[test]
fn version_create_form_a_and_form_b() {
    let form_a = Action::Version(VersionAction::Create(VersionCreate::Document {
        published: id("a"),
        document: document(&json!({"_id": "versions.r1.a", "_type": "post", "title": "A"})),
    }));
    let form_b = |base: &str, if_base: Option<&str>| {
        Action::Version(VersionAction::Create(VersionCreate::Copy {
            published: id("a"),
            base: id(base),
            version: id("versions.r2.a"),
            if_base_revision: if_base.map(rev),
        }))
    };
    let mut lake = Lake::new(&[json!({"_id": "a", "_type": "post", "title": "P"})]);
    lake.act(std::slice::from_ref(&form_a)).unwrap();
    assert_eq!(lake.doc("versions.r1.a").unwrap()["title"], "A");
    let (_, kind) = failure(lake.act(&[form_a]));
    assert!(matches!(kind, ActionErrorKind::AlreadyExists { .. }));

    let (_, kind) = failure(lake.act(&[form_b("versions.r1.a", Some("stale"))]));
    assert!(matches!(kind, ActionErrorKind::RevisionMismatch { .. }));
    lake.act(&[form_b("versions.r1.a", Some("txn1"))]).unwrap();
    assert_eq!(
        lake.doc("versions.r2.a"),
        // `_system.base` names the copied document and its revision, as the
        // hosted API stores it (oracle `version-create-existing`).
        Some(written(
            json!({"_id": "versions.r2.a", "_type": "post", "title": "A",
            "_system": {"base": {"id": "versions.r1.a", "rev": "txn1"}}})
        ))
    );
    let (_, kind) = failure(lake.act(&[form_b("a", None)]));
    assert!(matches!(kind, ActionErrorKind::AlreadyExists { .. }));
    let (_, kind) = failure(lake.act(&[form_b("drafts.a", None)]));
    assert!(matches!(kind, ActionErrorKind::NotFound { .. }));
}

#[test]
fn version_discard() {
    let discard = Action::Version(VersionAction::Discard {
        version: id("versions.r1.a"),
        history: DeleteHistory::Keep,
        if_revision: None,
    });
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "t"}),
        json!({"_id": "versions.r1.a", "_type": "t"}),
    ]);
    let stale = Action::Version(VersionAction::Discard {
        version: id("versions.r1.a"),
        history: DeleteHistory::Keep,
        if_revision: Some("stale".parse().unwrap()),
    });
    assert!(matches!(
        failure(lake.act(&[stale])).1,
        ActionErrorKind::RevisionMismatch { .. }
    ));
    assert_eq!(lake.ids(), ["a", "versions.r1.a"]);
    let pinned = Action::Version(VersionAction::Discard {
        version: id("versions.r1.a"),
        history: DeleteHistory::Keep,
        if_revision: Some("r0".parse().unwrap()),
    });
    lake.act(&[pinned]).unwrap();
    assert_eq!(lake.ids(), ["a"]);
    assert!(matches!(
        failure(lake.act(&[discard])).1,
        ActionErrorKind::NotFound { .. }
    ));
    let published = Action::Version(VersionAction::Discard {
        version: id("a"),
        history: DeleteHistory::Keep,
        if_revision: None,
    });
    assert!(matches!(
        failure(lake.act(&[published])).1,
        ActionErrorKind::WrongId { .. }
    ));
}

#[test]
fn draft_discard_enforces_if_revision_when_set() {
    let mut lake = Lake::new(&[json!({"_id": "drafts.a", "_type": "t"})]);
    let stale = Action::Discard {
        target: id("drafts.a"),
        history: DeleteHistory::Keep,
        if_revision: Some("stale".parse().unwrap()),
    };
    let (_, kind) = failure(lake.act(&[stale]));
    assert!(matches!(kind, ActionErrorKind::RevisionMismatch { .. }));
    assert_eq!(lake.ids(), ["drafts.a"]);

    let matching = Action::Discard {
        target: id("drafts.a"),
        history: DeleteHistory::Keep,
        if_revision: Some("r0".parse().unwrap()),
    };
    lake.act(&[matching]).unwrap();
    assert_eq!(lake.ids(), Vec::<String>::new());
}

#[test]
fn version_replace() {
    let replace = Action::Version(VersionAction::Replace {
        document: document(&json!({"_id": "versions.r1.a", "_type": "post", "whole": 1})),
    });
    let (_, kind) = failure(Lake::default().act(std::slice::from_ref(&replace)));
    assert!(
        matches!(kind, ActionErrorKind::ReplaceTargetMissing { id } if id == self::id("versions.r1.a"))
    );
    let mut lake = Lake::new(&[json!({"_id": "versions.r1.a", "_type": "post", "old": 1})]);
    lake.act(&[replace]).unwrap();
    assert_eq!(
        lake.doc("versions.r1.a"),
        Some(written(
            json!({"_id": "versions.r1.a", "_type": "post", "whole": 1})
        ))
    );
}

#[test]
fn version_unpublish_sets_system_delete() {
    let action = Action::Version(VersionAction::Unpublish {
        version: id("versions.r1.a"),
        published: id("a"),
    });
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "post", "title": "Live"}),
        json!({"_id": "versions.r1.a", "_type": "post", "title": "R", "_system": {"bundleId": "r1"}}),
    ]);
    lake.act(std::slice::from_ref(&action)).unwrap();
    assert_eq!(
        lake.doc("versions.r1.a"),
        Some(written(
            json!({"_id": "versions.r1.a", "_type": "post", "title": "R",
            "_system": {"bundleId": "r1", "delete": true}})
        ))
    );
    assert!(
        lake.doc("a").is_some(),
        "the release removes the published document, not this action"
    );

    let mut lake = Lake::new(&[json!({"_id": "a", "_type": "post", "title": "Live"})]);
    lake.act(std::slice::from_ref(&action)).unwrap();
    assert_eq!(
        lake.doc("versions.r1.a"),
        Some(written(
            json!({"_id": "versions.r1.a", "_type": "post", "title": "Live", "_system": {"delete": true}})
        ))
    );
    let (_, kind) = failure(Lake::default().act(&[action]));
    assert!(matches!(kind, ActionErrorKind::NotFound { .. }));
}

/// `_system` is server-managed: a version whose `_system` is not an
/// object is a broken store, reported, not overwritten.
#[test]
fn version_unpublish_refuses_a_system_field_that_is_not_an_object() {
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "post"}),
        json!({"_id": "versions.r1.a", "_type": "post", "_system": "x"}),
    ]);
    let action = Action::Version(VersionAction::Unpublish {
        version: id("versions.r1.a"),
        published: id("a"),
    });
    let (_, kind) = failure(lake.act(&[action]));
    assert!(
        matches!(kind, ActionErrorKind::SystemNotAnObject { .. }),
        "{kind:?}"
    );
}

#[test]
fn ids_of_the_wrong_variant_or_document_are_rejected() {
    let mut lake = Lake::new(&[
        json!({"_id": "a", "_type": "t"}),
        json!({"_id": "drafts.a", "_type": "t"}),
    ]);
    let publish_to = |published: &str| Action::Publish {
        source: id("drafts.a"),
        published: id(published),
        if_source_revision: None,
        if_published_revision: None,
    };
    for action in [
        edit("a", &json!({})),
        publish_to("b"),
        publish_to("drafts.a"),
        Action::Version(VersionAction::Unpublish {
            version: id("drafts.a"),
            published: id("a"),
        }),
        delete("a", &["drafts.b"]),
        delete("drafts.a", &[]),
        unpublish("versions.r1.a"),
        Action::ReplaceDraft {
            published: id("a"),
            document: document(&json!({"_id": "versions.r1.a", "_type": "t"})),
        },
    ] {
        let (_, kind) = failure(lake.act(std::slice::from_ref(&action)));
        assert!(
            matches!(kind, ActionErrorKind::WrongId { .. }),
            "{action:?}: {kind:?}"
        );
    }
    assert_eq!(lake.rev("drafts.a").as_deref(), Some("r0"));
}

#[test]
fn action_families_are_sorted_and_distinct() {
    let actions = [
        edit("drafts.b", &json!({})),
        publish("versions.r1.a"),
        delete("a", &["drafts.a"]),
    ];
    let families = action_families(&actions);
    let bases: Vec<&str> = families.iter().map(DocumentFamily::base).collect();
    assert_eq!(bases, ["a", "b"]);
}

/// Version actions write their families too, so the store must lock them:
/// every form of every version action names its family.
#[test]
fn version_actions_lock_their_families() {
    let actions = [
        Action::Version(VersionAction::Create(VersionCreate::Document {
            published: id("a"),
            document: document(&json!({"_id": "versions.r1.a", "_type": "t"})),
        })),
        Action::Version(VersionAction::Create(VersionCreate::Copy {
            published: id("b"),
            base: id("drafts.b"),
            version: id("versions.r1.b"),
            if_base_revision: None,
        })),
        Action::Version(VersionAction::Discard {
            version: id("versions.r1.c"),
            history: DeleteHistory::Keep,
            if_revision: None,
        }),
        Action::Version(VersionAction::Replace {
            document: document(&json!({"_id": "drafts.d", "_type": "t"})),
        }),
        Action::Version(VersionAction::Unpublish {
            version: id("versions.r1.e"),
            published: id("e"),
        }),
    ];
    let families = action_families(&actions);
    let bases: Vec<&str> = families.iter().map(DocumentFamily::base).collect();
    assert_eq!(bases, ["a", "b", "c", "d", "e"]);
}
