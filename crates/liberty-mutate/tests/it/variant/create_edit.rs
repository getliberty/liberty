//! Document variant create and edit tests.

use liberty_mutate::{
    InvalidDocument, Mutation, TimeField, VariantAction, VariantBundle, VariantDocumentAction,
    VariantDocumentCreate, VariantError, plan_variant,
};
use serde_json::json;

use super::support::{apply_planned, compile_patch, def_doc, did, rev, unwrap_variant_err, vid};
use crate::fixtures;
use crate::transaction::memory::Memory;

fn assert_create_inline_rejections(mem: &mut Memory) {
    // Non-published published_id fails.
    let bad_pub = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("drafts.post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({"_type": "article"})),
        },
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_pub, mem).expect_err("draft published_id")),
        VariantError::InvalidPublishedId { .. }
    ));

    // Invalid client `_updatedAt` timestamp is validated and rejected (never stripped silently).
    let bad_updated_at = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({
                "_type": "article",
                "_updatedAt": "not-a-date"
            })),
        },
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_updated_at, mem).expect_err("bad _updatedAt")),
        VariantError::InvalidDocument(InvalidDocument::InvalidTimestamp(TimeField::UpdatedAt))
    ));
}

#[test]
fn document_variant_create_inline() {
    let mut mem = Memory::default();
    let action = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({"_type": "article", "title": "Salut"})),
        },
    });

    // Missing variant definition fails NotFound naming the definition id.
    assert!(matches!(
        unwrap_variant_err(plan_variant(&action, &mut mem).expect_err("missing definition")),
        VariantError::NotFound { id } if id == did("_.variants.fr")
    ));

    let mut mem = Memory::with(&[def_doc("fr")]);
    assert_create_inline_rejections(&mut mem);

    // Succeeds once definition exists; duplicate create fails AlreadyExists with target id.
    let mutations = plan_variant(&action, &mut mem).expect("create inline");
    apply_planned(&mut mem, &mutations, "t1");
    let expected_target = VariantBundle::Drafts
        .document_id(&did("post-1"), &vid("fr"))
        .expect("target id");
    assert!(matches!(
        unwrap_variant_err(plan_variant(&action, &mut mem).expect_err("already exists")),
        VariantError::AlreadyExists { id } if id == expected_target
    ));
}

fn assert_copy_base_guards(mem: &mut Memory) {
    // Missing baseId is NotFound naming the missing baseId.
    let missing_base = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Copy {
            base_id: did("nonexistent"),
            if_base_revision: None,
        },
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&missing_base, mem).expect_err("missing base")),
        VariantError::NotFound { id } if id == did("nonexistent")
    ));

    // Mismatched ifBaseRevisionId is RevisionMismatch naming baseId.
    let bad_rev = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Copy {
            base_id: did("post-1"),
            if_base_revision: Some(rev("wrong")),
        },
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_rev, mem).expect_err("bad base rev")),
        VariantError::RevisionMismatch { id, .. } if id == did("post-1")
    ));
}

#[test]
fn document_variant_create_from_base_id_and_if_base_revision() {
    let mut mem = Memory::with(&[
        def_doc("fr"),
        json!({
            "_id": "post-1",
            "_type": "article",
            "title": "Hello",
            "_system": {"bundleId": "should-be-stripped"}
        }),
    ]);

    assert_copy_base_guards(&mut mem);

    // Matching ifBaseRevisionId copies content with fresh server `_system`.
    let good = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Copy {
            base_id: did("post-1"),
            if_base_revision: Some(rev("r0")),
        },
    });
    let mutations = plan_variant(&good, &mut mem).expect("copy from base");
    apply_planned(&mut mem, &mutations, "t1");

    let target_doc_id = VariantBundle::Drafts
        .document_id(&did("post-1"), &vid("fr"))
        .expect("target id");
    let copied = &mem.json()[&target_doc_id.to_string()];
    assert_eq!(copied["title"], "Hello");
    assert_eq!(copied["_type"], "article");
    assert_eq!(copied["_system"]["bundleId"], "drafts");

    // Second copy into same target fails AlreadyExists with target id.
    assert!(matches!(
        unwrap_variant_err(plan_variant(&good, &mut mem).expect_err("already exists")),
        VariantError::AlreadyExists { id } if id == target_doc_id
    ));
}

#[test]
fn document_variant_edit() {
    let mut mem = Memory::with(&[def_doc("fr")]);
    let draft_id = VariantBundle::Drafts
        .document_id(&did("post-1"), &vid("fr"))
        .expect("draft id");

    let edit_action = VariantAction::Document(VariantDocumentAction::Edit {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        patch: compile_patch(json!({"id": "post-1", "set": {"title": "Modifié"}})),
    });

    // Missing target AND missing both published sibling and base published fails NotFound.
    assert!(matches!(
        unwrap_variant_err(plan_variant(&edit_action, &mut mem).expect_err("missing all")),
        VariantError::NotFound { id } if id == draft_id
    ));

    // Missing target with ifRevisionID fails RevisionMismatch (cannot match a missing doc).
    let guarded_edit = VariantAction::Document(VariantDocumentAction::Edit {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        patch: compile_patch(
            json!({"id": "post-1", "ifRevisionID": "r0", "set": {"title": "Modifié"}}),
        ),
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&guarded_edit, &mut mem).expect_err("guarded missing")),
        VariantError::RevisionMismatch { id, .. } if id == draft_id
    ));

    // Editing an existing draft variant emits a single Patch.
    let create = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({"_type": "article", "title": "Original"})),
        },
    });
    let mutations = plan_variant(&create, &mut mem).expect("create");
    apply_planned(&mut mem, &mutations, "t1");

    let mutations = plan_variant(&edit_action, &mut mem).expect("edit existing");
    assert_eq!(mutations.len(), 1);
    assert!(matches!(&mutations[0], Mutation::Patch(_)));
    apply_planned(&mut mem, &mutations, "t2");
    assert_eq!(mem.json()[&draft_id.to_string()]["title"], "Modifié");
}

fn assert_auto_seed_from_published_sibling(draft_id: &str, edit_draft: &VariantAction) {
    let mut mem = Memory::with(&[
        def_doc("fr"),
        json!({"_id": "post-1", "_type": "article", "title": "Base EN", "body": "English"}),
    ]);
    let create_pub_var = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Published,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({
                "_type": "article",
                "title": "Published FR",
                "body": "Français"
            })),
        },
    });
    let mutations = plan_variant(&create_pub_var, &mut mem).expect("seed published variant");
    apply_planned(&mut mem, &mutations, "t1");

    let mutations = plan_variant(edit_draft, &mut mem).expect("auto-seed from published sibling");
    assert_eq!(mutations.len(), 2);
    assert!(matches!(&mutations[0], Mutation::Create(_)));
    assert!(matches!(&mutations[1], Mutation::Patch(_)));
    apply_planned(&mut mem, &mutations, "t2");

    let draft_doc = &mem.json()[draft_id];
    assert_eq!(draft_doc["title"], "Draft FR v2");
    assert_eq!(
        draft_doc["body"], "Français",
        "must inherit untouched fields from published variant sibling"
    );
    assert_eq!(draft_doc["_system"]["bundleId"], "drafts");
}

#[test]
fn document_variant_edit_auto_seeds_from_published_sibling_or_base() {
    let draft_id = VariantBundle::Drafts
        .document_id(&did("post-1"), &vid("fr"))
        .expect("draft id");
    let edit_draft = VariantAction::Document(VariantDocumentAction::Edit {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        patch: compile_patch(json!({"id": "post-1", "set": {"title": "Draft FR v2"}})),
    });

    // Case (a): Missing draft variant seeds from published variant sibling (preferring it over base).
    assert_auto_seed_from_published_sibling(&draft_id.to_string(), &edit_draft);

    // Case (b): Never published variant falls back to base published document.
    let mut mem_base = Memory::with(&[
        def_doc("fr"),
        json!({"_id": "post-1", "_type": "article", "title": "Base EN", "body": "English"}),
    ]);
    let mutations = plan_variant(&edit_draft, &mut mem_base).expect("auto-seed from base");
    assert_eq!(mutations.len(), 2);
    apply_planned(&mut mem_base, &mutations, "t1");

    let draft_doc = &mem_base.json()[&draft_id.to_string()];
    assert_eq!(draft_doc["title"], "Draft FR v2");
    assert_eq!(draft_doc["body"], "English");
    assert_eq!(draft_doc["_system"]["bundleId"], "drafts");
    assert_eq!(mem_base.json()["post-1"]["title"], "Base EN");
}
