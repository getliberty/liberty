//! Document variant unpublish, delete, and purge tests.

use liberty_mutate::{
    DeleteHistory, Mutation, VariantAction, VariantBundle, VariantDocumentAction,
    VariantDocumentCreate, VariantError, plan_variant,
};
use serde_json::json;

use super::support::{apply_planned, def_doc, did, rid, unwrap_variant_err, vid};
use crate::fixtures;
use crate::transaction::memory::Memory;

fn assert_soft_and_hard_unpublish(mem: &mut Memory) {
    // 1. Soft unpublish in release marks `_system.delete: true` on release variant.
    let rel = rid("r1");
    let soft = VariantAction::Document(VariantDocumentAction::Unpublish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Release(rel.clone()),
    });
    let mutations = plan_variant(&soft, mem).expect("soft unpublish");
    apply_planned(mem, &mutations, "t2");

    let rel_var_id = VariantBundle::Release(rel)
        .document_id(&did("post-1"), &vid("fr"))
        .expect("rel var id")
        .to_string();
    let rel_doc = &mem.json()[&rel_var_id];
    assert_eq!(rel_doc["title"], "Live FR");
    assert_eq!(rel_doc["_system"]["delete"], true);
    assert_eq!(rel_doc["_system"]["bundleId"], "r1");

    // 2. Hard unpublish (Published bundle) deletes published variant and recreates draft variant.
    let hard = VariantAction::Document(VariantDocumentAction::Unpublish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Published,
    });
    let mutations = plan_variant(&hard, mem).expect("hard unpublish");
    apply_planned(mem, &mutations, "t3");

    let pub_var_id = VariantBundle::Published
        .document_id(&did("post-1"), &vid("fr"))
        .expect("pub var id")
        .to_string();
    let draft_var_id = VariantBundle::Drafts
        .document_id(&did("post-1"), &vid("fr"))
        .expect("draft var id")
        .to_string();

    assert!(!mem.docs.contains_key(&pub_var_id));
    let draft_doc = &mem.json()[&draft_var_id];
    assert_eq!(draft_doc["title"], "Live FR");
    assert_eq!(draft_doc["_system"]["bundleId"], "drafts");
    assert_eq!(mem.json()["post-1"]["title"], "Base Published");
}

#[test]
fn document_variant_unpublish() {
    let mut mem = Memory::with(&[
        def_doc("fr"),
        json!({"_id": "post-1", "_type": "article", "title": "Base Published"}),
    ]);

    // Unpublishing Drafts bundle is rejected.
    let bad = VariantAction::Document(VariantDocumentAction::Unpublish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad, &mut mem).expect_err("drafts invalid")),
        VariantError::InvalidBundle { bundle_id } if bundle_id == "drafts"
    ));

    // Seed published variant.
    let create_pub = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Published,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({"_type": "article", "title": "Live FR"})),
        },
    });
    let mutations = plan_variant(&create_pub, &mut mem).expect("create pub var");
    apply_planned(&mut mem, &mutations, "t1");

    assert_soft_and_hard_unpublish(&mut mem);
}

#[test]
fn document_variant_unpublish_preserves_existing_draft_and_release_edits() {
    let mut mem = Memory::with(&[def_doc("fr")]);
    let rel = rid("r1");

    for (bundle, title, tx) in [
        (VariantBundle::Published, "Live FR", "t1"),
        (VariantBundle::Drafts, "Existing Draft FR", "t2"),
        (
            VariantBundle::Release(rel.clone()),
            "Release Draft FR",
            "t3",
        ),
    ] {
        let create = VariantAction::Document(VariantDocumentAction::Create {
            published_id: did("post-1"),
            variant_id: vid("fr"),
            bundle,
            source: VariantDocumentCreate::Document {
                document: fixtures::doc(&json!({"_type": "article", "title": title})),
            },
        });
        let mutations = plan_variant(&create, &mut mem).expect("create");
        apply_planned(&mut mem, &mutations, tx);
    }

    // Soft unpublish preserves existing release variant content while marking `_system.delete: true`.
    let soft = VariantAction::Document(VariantDocumentAction::Unpublish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Release(rel.clone()),
    });
    let mutations = plan_variant(&soft, &mut mem).expect("soft unpublish");
    apply_planned(&mut mem, &mutations, "t4");
    let rel_id = VariantBundle::Release(rel)
        .document_id(&did("post-1"), &vid("fr"))
        .expect("rel id")
        .to_string();
    assert_eq!(mem.json()[&rel_id]["title"], "Release Draft FR");
    assert_eq!(mem.json()[&rel_id]["_system"]["delete"], true);

    // Hard unpublish deletes published variant without overwriting existing draft variant.
    let hard = VariantAction::Document(VariantDocumentAction::Unpublish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Published,
    });
    let mutations = plan_variant(&hard, &mut mem).expect("hard unpublish");
    assert_eq!(mutations.len(), 1, "existing draft must not be overwritten");
    apply_planned(&mut mem, &mutations, "t5");
    let draft_id = VariantBundle::Drafts
        .document_id(&did("post-1"), &vid("fr"))
        .expect("draft id")
        .to_string();
    assert_eq!(mem.json()[&draft_id]["title"], "Existing Draft FR");
}

fn seed_draft_and_published_variants(mem: &mut Memory) {
    for (bundle, tx) in [
        (VariantBundle::Drafts, "t1"),
        (VariantBundle::Published, "t2"),
    ] {
        let create = VariantAction::Document(VariantDocumentAction::Create {
            published_id: did("post-1"),
            variant_id: vid("fr"),
            bundle,
            source: VariantDocumentCreate::Document {
                document: fixtures::doc(&json!({"_type": "article", "title": "FR"})),
            },
        });
        let mutations = plan_variant(&create, mem).expect("create");
        apply_planned(mem, &mutations, tx);
    }
}

#[test]
fn document_variant_delete_and_purge() {
    let mut mem = Memory::with(&[
        def_doc("fr"),
        json!({"_id": "post-1", "_type": "article", "title": "Base"}),
    ]);

    // Missing variant document fails NotFound.
    let missing = VariantAction::Document(VariantDocumentAction::Delete {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        history: DeleteHistory::Keep,
    });
    let draft_var_doc_id = VariantBundle::Drafts
        .document_id(&did("post-1"), &vid("fr"))
        .expect("draft var id");
    assert!(matches!(
        unwrap_variant_err(plan_variant(&missing, &mut mem).expect_err("missing")),
        VariantError::NotFound { id } if id == draft_var_doc_id
    ));

    // Create draft and published variants.
    seed_draft_and_published_variants(&mut mem);

    // Delete draft with purge = true; published variant and base remain untouched.
    let del_purge = VariantAction::Document(VariantDocumentAction::Delete {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        history: DeleteHistory::Purge,
    });
    let mutations = plan_variant(&del_purge, &mut mem).expect("delete purge");
    assert_eq!(mutations.len(), 1);
    match &mutations[0] {
        Mutation::Delete(del) => assert_eq!(del.history, DeleteHistory::Purge),
        other => panic!("expected Delete, got {other:?}"),
    }
    apply_planned(&mut mem, &mutations, "t3");

    let draft_var_id = draft_var_doc_id.to_string();
    let pub_var_id = VariantBundle::Published
        .document_id(&did("post-1"), &vid("fr"))
        .expect("pub var id")
        .to_string();
    assert!(!mem.docs.contains_key(&draft_var_id));
    assert!(mem.docs.contains_key(&pub_var_id));
    assert!(mem.docs.contains_key("post-1"));
}
