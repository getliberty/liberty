//! Multi-action batch read-your-own-writes, atomicity, and concurrent family-lock
//! serialization for content variants.

use liberty_core::{AclMode, DocumentId};
use liberty_mutate::{
    Conditions, Patch, Target, VariantAction, VariantBundle, VariantDocumentAction,
    VariantDocumentCreate, VariantError,
};
use liberty_store::CommitError;
use liberty_value::Value;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{compile_patch, read_doc, req};
use crate::fixture::{dataset, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn multi_action_variant_batch_sees_earlier_writes_and_is_atomic(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let vid: liberty_core::VariantId = "vip".parse().unwrap();
    let pub_id: DocumentId = "item-1".parse().unwrap();
    let draft_var_id = VariantBundle::Drafts.document_id(&pub_id, &vid).unwrap();
    let pub_var_id = VariantBundle::Published.document_id(&pub_id, &vid).unwrap();

    // Atomic batch: action 0 creates definition `temp`, action 1 fails on missing `ghost`.
    let fail = store
        .commit(
            &ds,
            req(
                "t-fail",
                vec![
                    VariantAction::definition_create(
                        "temp".parse().unwrap(),
                        Conditions::empty(),
                        None,
                        None,
                    ),
                    VariantAction::DefinitionDelete {
                        id: "ghost".parse().unwrap(),
                        if_revision: None,
                    },
                ],
            ),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        fail,
        CommitError::Variant { index: 1, kind } if matches!(*kind, VariantError::NotFound { .. })
    ));
    assert!(read_doc(&store, &ds, "_.variants.temp").await.is_none());

    // Multi-action batch: create definition -> create draft variant -> edit it -> publish it.
    let body: Value = r#"{"_type":"item","title":"Initial"}"#.parse().unwrap();
    let edit_patch = Patch {
        target: Target::Id(draft_var_id.clone()),
        if_revision_id: None,
        ops: liberty_mutate::decode_patch_ops(&r#"{"set":{"title":"Updated"}}"#.parse().unwrap())
            .unwrap(),
    }
    .into_compiled()
    .unwrap();

    store
        .commit(
            &ds,
            req(
                "t-chain",
                vec![
                    VariantAction::definition_create(vid.clone(), Conditions::empty(), None, None),
                    VariantAction::Document(VariantDocumentAction::Create {
                        published_id: pub_id.clone(),
                        variant_id: vid.clone(),
                        bundle: VariantBundle::Drafts,
                        source: VariantDocumentCreate::Document { document: body },
                    }),
                    VariantAction::Document(VariantDocumentAction::Edit {
                        published_id: pub_id.clone(),
                        variant_id: vid.clone(),
                        bundle: VariantBundle::Drafts,
                        patch: edit_patch,
                    }),
                    VariantAction::Document(VariantDocumentAction::Publish {
                        published_id: pub_id,
                        variant_id: vid,
                        bundle: VariantBundle::Drafts,
                        if_version_revision: None,
                        if_published_variant_revision: None,
                    }),
                ],
            ),
        )
        .await
        .unwrap();

    assert!(read_doc(&store, &ds, "_.variants.vip").await.is_some());
    assert!(
        read_doc(&store, &ds, &draft_var_id.to_string())
            .await
            .is_none()
    );
    let published = read_doc(&store, &ds, &pub_var_id.to_string())
        .await
        .unwrap();
    assert_eq!(
        published.get("title").and_then(Value::as_str),
        Some("Updated")
    );
    assert_eq!(
        published
            .get("_system")
            .and_then(|s| s.get("variants"))
            .and_then(Value::as_array)
            .and_then(|a| a.get(0))
            .and_then(|v| v.get("_ref"))
            .and_then(Value::as_str),
        Some("_.variants.vip")
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_variant_edits_serialize_via_family_locks(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let vid: liberty_core::VariantId = "race".parse().unwrap();
    let pub_id: DocumentId = "doc1".parse().unwrap();
    let pub_var_id = VariantBundle::Published.document_id(&pub_id, &vid).unwrap();
    let body: Value = r#"{"_type":"counter","n":0}"#.parse().unwrap();

    store
        .commit(
            &ds,
            req(
                "t0",
                vec![
                    VariantAction::definition_create(vid.clone(), Conditions::empty(), None, None),
                    VariantAction::Document(VariantDocumentAction::Create {
                        published_id: pub_id.clone(),
                        variant_id: vid.clone(),
                        bundle: VariantBundle::Published,
                        source: VariantDocumentCreate::Document { document: body },
                    }),
                ],
            ),
        )
        .await
        .unwrap();

    let inc_patch = compile_patch(&pub_var_id.to_string(), &json!({"inc": {"n": 1}}));
    let mut handles = Vec::new();
    for i in 0..4 {
        let s = store.clone();
        let d = ds.clone();
        let p = pub_id.clone();
        let v = vid.clone();
        let patch = inc_patch.clone();
        handles.push(tokio::spawn(async move {
            s.commit(
                &d,
                req(
                    &format!("t-inc-{i}"),
                    vec![VariantAction::Document(VariantDocumentAction::Edit {
                        published_id: p,
                        variant_id: v,
                        bundle: VariantBundle::Published,
                        patch,
                    })],
                ),
            )
            .await
        }));
    }

    let mut committed = 0_u32;
    for handle in handles {
        match handle.await.unwrap() {
            Ok(_) => committed += 1,
            Err(CommitError::Conflict) => {}
            Err(other) => panic!("unexpected error during concurrent variant edits: {other:?}"),
        }
    }
    assert!(committed >= 1, "at least one concurrent edit must commit");
    let final_doc = read_doc(&store, &ds, &pub_var_id.to_string())
        .await
        .unwrap();
    assert_eq!(
        final_doc.get("n").and_then(Value::as_f64),
        Some(f64::from(committed)),
        "no lost updates: final counter must equal committed count"
    );
}
