//! SSOT invariant tests for [`VariantAction::for_each_id`]: every document read
//! or written by [`plan_variant`] is covered by `for_each_id`, and invalid
//! bundle/id errors match identically.

use std::collections::BTreeSet;

use liberty_core::DocumentId;
use liberty_mutate::{
    DeleteHistory, Mutation, MutationDecodeErrorKind, NewId, StoredDocument, Target, TxnSource,
    TxnView, VariantAction, VariantBundle, VariantDocumentAction, VariantDocumentCreate,
    VariantError, decode_action_patch, plan_variant,
};
use liberty_value::{Object, Value};
use serde_json::json;

use super::support::{compile_patch, conds, def_doc, did, rev, rid, unwrap_variant_err, vid};
use crate::transaction::memory::{Memory, UnsupportedQuery};

struct RecordingSource<'a> {
    inner: &'a mut Memory,
    reads: BTreeSet<String>,
}

impl TxnSource for RecordingSource<'_> {
    type Error = UnsupportedQuery;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
        self.reads.insert(id.to_string());
        self.inner.document(id)
    }

    fn select(
        &mut self,
        query: &str,
        params: &Object,
        view: &TxnView<'_>,
        limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error> {
        self.inner.select(query, params, view, limit)
    }
}

fn written_id(m: &Mutation) -> String {
    match m {
        Mutation::Create(doc) => match doc.id() {
            NewId::Given(id) => id.to_string(),
            NewId::Prefix(_) | NewId::Generated => panic!("variant create must name an id"),
        },
        Mutation::CreateOrReplace(doc) | Mutation::CreateIfNotExists(doc) => doc.id().to_string(),
        Mutation::Patch(p) => match p.target() {
            Target::Id(id) => id.to_string(),
            Target::Query { .. } => panic!("variant patch must target an id"),
        },
        Mutation::Delete(d) => match &d.target {
            Target::Id(id) => id.to_string(),
            Target::Query { .. } => panic!("variant delete must target an id"),
        },
    }
}

fn assert_for_each_id_covers(action: &VariantAction, memory: &mut Memory) {
    let mut declared = BTreeSet::new();
    action
        .for_each_id(|id| {
            declared.insert(id.to_string());
        })
        .expect("valid action must resolve targets");

    let mut spy = RecordingSource {
        inner: memory,
        reads: BTreeSet::new(),
    };
    let mutations = plan_variant(action, &mut spy).expect("valid action must plan");

    for read in &spy.reads {
        assert!(
            declared.contains(read),
            "plan_variant read {read} not declared by for_each_id ({declared:?})"
        );
    }
    for mutation in &mutations {
        let written = written_id(mutation);
        assert!(
            declared.contains(&written),
            "plan_variant wrote {written} not declared by for_each_id ({declared:?})"
        );
    }
}

#[test]
fn for_each_id_covers_every_read_and_write_of_plan_variant() {
    let v = vid("tier-a");
    let pub_id = did("item-1");
    let rel = VariantBundle::Release(rid("rel-1"));
    let pub_var = VariantBundle::Published.document_id(&pub_id, &v).unwrap();
    let draft_var = VariantBundle::Drafts.document_id(&pub_id, &v).unwrap();
    let rel_var = rel.document_id(&pub_id, &v).unwrap();
    let patch_def = compile_patch(json!({"id": "_.variants.tier-a", "set": {"priority": 2}}));
    let patch_doc = compile_patch(json!({"id": "item-1", "set": {"title": "Edited"}}));

    // Definition create (empty store)
    let mut empty = Memory::default();
    assert_for_each_id_covers(
        &VariantAction::definition_create(v.clone(), conds(&[("tier", "a")]), Some(1), None),
        &mut empty,
    );

    // Definition edit & delete (existing definition at revision r0)
    let mut with_def = Memory::with(&[def_doc("tier-a")]);
    assert_for_each_id_covers(
        &VariantAction::DefinitionEdit {
            id: v.clone(),
            patch: patch_def,
            if_revision: Some(rev("r0")),
        },
        &mut with_def,
    );
    assert_for_each_id_covers(
        &VariantAction::DefinitionDelete {
            id: v.clone(),
            if_revision: Some(rev("r0")),
        },
        &mut with_def,
    );

    // Document create (Form A & Copy Form B) and missing-target edit across bundles
    let mut base_mem = Memory::with(&[
        def_doc("tier-a"),
        json!({"_id": "item-1", "_type": "item", "title": "Base"}),
        json!({"_id": "other-1", "_type": "item", "title": "Copy"}),
    ]);
    let body: Value = r#"{"_type":"item","title":"New"}"#.parse().unwrap();
    for bundle in [VariantBundle::Published, VariantBundle::Drafts, rel.clone()] {
        assert_for_each_id_covers(
            &VariantAction::Document(VariantDocumentAction::Create {
                published_id: pub_id.clone(),
                variant_id: v.clone(),
                bundle: bundle.clone(),
                source: VariantDocumentCreate::Document {
                    document: body.clone(),
                },
            }),
            &mut base_mem,
        );
        assert_for_each_id_covers(
            &VariantAction::Document(VariantDocumentAction::Create {
                published_id: pub_id.clone(),
                variant_id: v.clone(),
                bundle: bundle.clone(),
                source: VariantDocumentCreate::Copy {
                    base_id: did("other-1"),
                    if_base_revision: Some(rev("r0")),
                },
            }),
            &mut base_mem,
        );
        assert_for_each_id_covers(
            &VariantAction::Document(VariantDocumentAction::Edit {
                published_id: pub_id.clone(),
                variant_id: v.clone(),
                bundle,
                patch: patch_doc.clone(),
            }),
            &mut base_mem,
        );
    }

    // Existing variant documents across all bundles: edit, publish, unpublish (hard & soft), delete
    let mut full = Memory::with(&[
        def_doc("tier-a"),
        json!({"_id": "item-1", "_type": "item", "title": "Base"}),
        json!({"_id": pub_var.to_string(), "_type": "item", "title": "PubVar"}),
        json!({"_id": draft_var.to_string(), "_type": "item", "title": "DraftVar"}),
        json!({"_id": rel_var.to_string(), "_type": "item", "title": "RelVar"}),
    ]);
    for bundle in [VariantBundle::Published, VariantBundle::Drafts, rel.clone()] {
        assert_for_each_id_covers(
            &VariantAction::Document(VariantDocumentAction::Edit {
                published_id: pub_id.clone(),
                variant_id: v.clone(),
                bundle: bundle.clone(),
                patch: patch_doc.clone(),
            }),
            &mut full,
        );
        assert_for_each_id_covers(
            &VariantAction::Document(VariantDocumentAction::Delete {
                published_id: pub_id.clone(),
                variant_id: v.clone(),
                bundle,
                history: DeleteHistory::Keep,
            }),
            &mut full,
        );
    }
    for bundle in [VariantBundle::Drafts, rel.clone()] {
        assert_for_each_id_covers(
            &VariantAction::Document(VariantDocumentAction::Publish {
                published_id: pub_id.clone(),
                variant_id: v.clone(),
                bundle,
                if_version_revision: Some(rev("r0")),
                if_published_variant_revision: Some(rev("r0")),
            }),
            &mut full,
        );
    }
    for bundle in [VariantBundle::Published, rel] {
        assert_for_each_id_covers(
            &VariantAction::Document(VariantDocumentAction::Unpublish {
                published_id: pub_id.clone(),
                variant_id: v.clone(),
                bundle,
            }),
            &mut full,
        );
    }
}

#[test]
fn for_each_id_matches_plan_variant_on_invalid_bundles_and_ids() {
    let v = vid("tier-a");
    let mut mem = Memory::with(&[def_doc("tier-a")]);
    let bad_actions = [
        VariantAction::Document(VariantDocumentAction::Publish {
            published_id: did("item-1"),
            variant_id: v.clone(),
            bundle: VariantBundle::Published,
            if_version_revision: None,
            if_published_variant_revision: None,
        }),
        VariantAction::Document(VariantDocumentAction::Unpublish {
            published_id: did("item-1"),
            variant_id: v.clone(),
            bundle: VariantBundle::Drafts,
        }),
        VariantAction::Document(VariantDocumentAction::Delete {
            published_id: did("drafts.item-1"),
            variant_id: v,
            bundle: VariantBundle::Published,
            history: DeleteHistory::Keep,
        }),
    ];
    for action in bad_actions {
        let e1 = action.for_each_id(|_| {}).unwrap_err();
        let e2 = unwrap_variant_err(plan_variant(&action, &mut mem).unwrap_err());
        assert_eq!(e1.to_string(), e2.to_string());
        assert!(matches!(
            e1,
            VariantError::InvalidBundle { .. } | VariantError::InvalidPublishedId { .. }
        ));
    }
}

#[test]
fn action_patch_decodes_if_revision_id_and_rejects_target_keys() {
    let target = did("item-1");
    let plain = decode_action_patch(
        target.clone(),
        &crate::fixtures::doc(&json!({"set": {"a": 1}})),
    )
    .expect("plain action patch decodes");
    assert_eq!(plain.if_revision_id(), None);

    let guarded = decode_action_patch(
        target.clone(),
        &crate::fixtures::doc(&json!({"ifRevisionID": "rev-1", "set": {"a": 2}})),
    )
    .expect("guarded action patch decodes");
    assert_eq!(guarded.if_revision_id(), Some(&rev("rev-1")));

    for bad in [
        json!({"id": "item-1", "set": {"a": 1}}),
        json!({"query": "*[_id == 'a']", "set": {"a": 1}}),
        json!({"params": {}, "set": {"a": 1}}),
        json!({"bogus": 1}),
    ] {
        let error = decode_action_patch(target.clone(), &crate::fixtures::doc(&bad)).unwrap_err();
        assert!(
            matches!(error, MutationDecodeErrorKind::Malformed(_)),
            "{bad}: {error:?}"
        );
    }
}
