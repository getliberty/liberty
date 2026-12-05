//! Document variant publish tests (drafts and release bundles).

use liberty_core::{DocumentId, ReleaseId};
use liberty_mutate::{
    VariantAction, VariantBundle, VariantDocumentAction, VariantDocumentCreate, VariantError,
    plan_variant,
};
use serde_json::json;

use super::support::{apply_planned, def_doc, did, rev, rid, unwrap_variant_err, vid};
use crate::fixtures;
use crate::transaction::memory::Memory;

fn assert_draft_publish_guards(
    mem: &mut Memory,
    draft_var_doc_id: &DocumentId,
    pub_var_doc_id: &DocumentId,
) {
    // Revision guard mismatch on source fails naming source id.
    let bad_src_rev = VariantAction::Document(VariantDocumentAction::Publish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        if_version_revision: Some(rev("stale")),
        if_published_variant_revision: None,
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_src_rev, mem).expect_err("bad source rev")),
        VariantError::RevisionMismatch { id, .. } if &id == draft_var_doc_id
    ));

    // Revision guard on absent published variant fails naming target id.
    let bad_pub_rev = VariantAction::Document(VariantDocumentAction::Publish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        if_version_revision: Some(rev("t1")),
        if_published_variant_revision: Some(rev("anything")),
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_pub_rev, mem).expect_err("missing target rev")),
        VariantError::RevisionMismatch { id, .. } if &id == pub_var_doc_id
    ));
}

fn seed_draft_variant_with_weak_ref(mem: &mut Memory) {
    let create_draft = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({
                "_type": "article",
                "title": "Draft FR",
                "author": {
                    "_ref": "author-1",
                    "_weak": true,
                    "_strengthenOnPublish": {"type": "author"}
                }
            })),
        },
    });
    let mutations = plan_variant(&create_draft, mem).expect("create draft");
    apply_planned(mem, &mutations, "t1");
}

#[test]
fn document_variant_publish() {
    let mut mem = Memory::with(&[
        def_doc("fr"),
        json!({"_id": "post-1", "_type": "article", "title": "Base Published"}),
    ]);

    // Publishing from Published bundle is rejected.
    let invalid_bundle = VariantAction::Document(VariantDocumentAction::Publish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Published,
        if_version_revision: None,
        if_published_variant_revision: None,
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&invalid_bundle, &mut mem).expect_err("published invalid")),
        VariantError::InvalidBundle { bundle_id } if bundle_id == "published"
    ));

    // Create draft variant with a weak `_strengthenOnPublish` reference.
    seed_draft_variant_with_weak_ref(&mut mem);

    let draft_var_doc_id = VariantBundle::Drafts
        .document_id(&did("post-1"), &vid("fr"))
        .expect("draft var id");
    let pub_var_doc_id = VariantBundle::Published
        .document_id(&did("post-1"), &vid("fr"))
        .expect("pub var id");
    assert_draft_publish_guards(&mut mem, &draft_var_doc_id, &pub_var_doc_id);

    // Valid publish writes published variant, strengthens ref, deletes draft, leaves base intact.
    let publish = VariantAction::Document(VariantDocumentAction::Publish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        if_version_revision: Some(rev("t1")),
        if_published_variant_revision: None,
    });
    let mutations = plan_variant(&publish, &mut mem).expect("publish");
    assert_eq!(mutations.len(), 2);
    apply_planned(&mut mem, &mutations, "t2");

    let pub_var_id = pub_var_doc_id.to_string();
    let draft_var_id = draft_var_doc_id.to_string();

    assert!(!mem.docs.contains_key(&draft_var_id), "source deleted");
    assert_eq!(
        mem.json()["post-1"]["title"],
        "Base Published",
        "base published document must never be touched"
    );
    let published_var = &mem.json()[&pub_var_id];
    assert_eq!(published_var["title"], "Draft FR");
    assert_eq!(published_var["author"], json!({"_ref": "author-1"}));
    assert!(published_var["_system"].get("bundleId").is_none());
    assert_eq!(
        published_var["_system"]["draft"],
        json!({"_ref": draft_var_id, "_weak": true})
    );
}

fn seed_published_and_release_variants(mem: &mut Memory, rel: &ReleaseId) {
    // Create initial published variant.
    let create_pub = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Published,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({"_type": "article", "title": "Live v1"})),
        },
    });
    let mutations = plan_variant(&create_pub, mem).expect("create pub");
    apply_planned(mem, &mutations, "t1");

    // Create release variant with updated content.
    let create_rel = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Release(rel.clone()),
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({"_type": "article", "title": "Release v2"})),
        },
    });
    let mutations = plan_variant(&create_rel, mem).expect("create rel");
    apply_planned(mem, &mutations, "t2");
}

#[test]
fn document_variant_publish_from_release_and_overwrite_existing() {
    let mut mem = Memory::with(&[
        def_doc("fr"),
        json!({"_id": "post-1", "_type": "article", "title": "Base"}),
    ]);
    let rel = rid("r1");
    seed_published_and_release_variants(&mut mem, &rel);

    let pub_doc_id = VariantBundle::Published
        .document_id(&did("post-1"), &vid("fr"))
        .expect("pub id");

    // Wrong if_published_variant_revision fails naming the target published variant id.
    let wrong = VariantAction::Document(VariantDocumentAction::Publish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Release(rel.clone()),
        if_version_revision: Some(rev("t2")),
        if_published_variant_revision: Some(rev("stale")),
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&wrong, &mut mem).expect_err("stale published rev")),
        VariantError::RevisionMismatch { id, .. } if id == pub_doc_id
    ));

    // Matching both revisions overwrites published variant and deletes release variant.
    let ok = VariantAction::Document(VariantDocumentAction::Publish {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Release(rel.clone()),
        if_version_revision: Some(rev("t2")),
        if_published_variant_revision: Some(rev("t1")),
    });
    let mutations = plan_variant(&ok, &mut mem).expect("publish from release");
    apply_planned(&mut mem, &mutations, "t3");

    let rel_id = VariantBundle::Release(rel)
        .document_id(&did("post-1"), &vid("fr"))
        .expect("rel id")
        .to_string();
    assert!(!mem.docs.contains_key(&rel_id));
    assert_eq!(mem.json()[&pub_doc_id.to_string()]["title"], "Release v2");
    assert_eq!(mem.json()["post-1"]["title"], "Base");
}
