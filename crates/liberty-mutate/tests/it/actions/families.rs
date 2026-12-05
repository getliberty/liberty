//! Every action kind writes only members of the families it locks
//! (`action_families`): the store's locked commit and `commit_txn` rely on
//! it (an action takes no family lock its expansion did not name; a write
//! outside them is refused as an invariant violation).

use std::collections::BTreeSet;

use liberty_mutate::{
    Action, DeleteHistory, IfExists, VersionAction, VersionCreate, action_families,
};
use serde_json::json;

use crate::actions::lake::{Lake, delete, document, edit, id, publish, unpublish};

/// Family `a` with every variant, and family `b` beside it.
fn lake() -> Lake {
    Lake::new(&[
        json!({"_id": "a", "_type": "t", "n": 0}),
        json!({"_id": "drafts.a", "_type": "t", "n": 1}),
        json!({"_id": "versions.r1.a", "_type": "t", "n": 2}),
        json!({"_id": "b", "_type": "t"}),
        json!({"_id": "drafts.b", "_type": "t"}),
    ])
}

/// Runs `action` on a fresh [`lake`]; it must write something, and only
/// members of its families.
fn writes_only_its_families(action: &Action) {
    let families: BTreeSet<String> = action_families(std::slice::from_ref(action))
        .iter()
        .map(|family| family.base().to_owned())
        .collect();
    let mut lake = lake();
    lake.act(std::slice::from_ref(action))
        .unwrap_or_else(|error| panic!("{action:?}: {error:?}"));
    assert!(!lake.written.is_empty(), "{action:?} wrote nothing");
    for written in &lake.written {
        let base = id(written).published().to_string();
        assert!(families.contains(&base), "{action:?} wrote {written}");
    }
}

#[test]
fn create_writes_only_its_family() {
    writes_only_its_families(&Action::Create {
        published: id("a"),
        document: document(&json!({"_id": "versions.r2.a", "_type": "t"})),
        if_exists: IfExists::Fail,
    });
}

#[test]
fn edit_writes_only_its_family() {
    writes_only_its_families(&edit("drafts.a", &json!({"set": {"n": 5}})));
}

#[test]
fn publish_writes_only_its_family() {
    writes_only_its_families(&publish("drafts.a"));
}

#[test]
fn unpublish_writes_only_its_family() {
    writes_only_its_families(&unpublish("drafts.a"));
}

#[test]
fn discard_writes_only_its_family() {
    writes_only_its_families(&Action::Discard {
        target: id("drafts.a"),
        history: DeleteHistory::Keep,
        if_revision: None,
    });
}

#[test]
fn delete_writes_only_its_family() {
    writes_only_its_families(&delete("a", &["drafts.a", "versions.r1.a"]));
}

#[test]
fn replace_draft_writes_only_its_family() {
    writes_only_its_families(&Action::ReplaceDraft {
        published: id("a"),
        document: document(&json!({"_id": "drafts.a", "_type": "t", "n": 9})),
    });
}

#[test]
fn version_actions_write_only_their_family() {
    writes_only_its_families(&Action::Version(VersionAction::Create(
        VersionCreate::Copy {
            published: id("a"),
            base: id("a"),
            version: id("versions.r2.a"),
            if_base_revision: None,
        },
    )));
    writes_only_its_families(&Action::Version(VersionAction::Discard {
        version: id("versions.r1.a"),
        history: DeleteHistory::Keep,
        if_revision: None,
    }));
    writes_only_its_families(&Action::Version(VersionAction::Replace {
        document: document(&json!({"_id": "versions.r1.a", "_type": "t", "n": 3})),
    }));
    writes_only_its_families(&Action::Version(VersionAction::Unpublish {
        version: id("versions.r1.a"),
        published: id("a"),
    }));
}
