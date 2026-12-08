//! Variant definition CRUD and error mapping through `Store::commit`.

use std::collections::BTreeMap;

use liberty_core::AclMode;
use liberty_mutate::{Conditions, VariantAction, VariantError};
use liberty_store::CommitError;
use liberty_value::Value;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{compile_patch, read_doc, req};
use crate::fixture::{dataset, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn variant_definition_crud_and_errors(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let vid: liberty_core::VariantId = "alpha".parse().unwrap();
    let conds = Conditions::try_from_map(BTreeMap::from([("tier".into(), "pro".into())])).unwrap();
    let meta: Value = r#"{"title":"Pro users"}"#.parse().unwrap();

    // Create succeeds and writes `_.variants.alpha`.
    store
        .commit(
            &ds,
            req(
                "t1",
                vec![VariantAction::definition_create(
                    vid.clone(),
                    conds.clone(),
                    Some(5),
                    Some(meta),
                )],
            ),
        )
        .await
        .unwrap();
    let def = read_doc(&store, &ds, "_.variants.alpha").await.unwrap();
    assert_eq!(
        def.get("_type").and_then(Value::as_str),
        Some("system.variant")
    );
    assert_eq!(def.get("name").and_then(Value::as_str), Some("alpha"));
    assert_eq!(def.get("priority").and_then(Value::as_f64), Some(5.0));

    // Duplicate create fails with `AlreadyExists`.
    let dup = store
        .commit(
            &ds,
            req(
                "t2",
                vec![VariantAction::definition_create(
                    vid.clone(),
                    conds,
                    None,
                    None,
                )],
            ),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &dup,
            CommitError::Variant { index: 0, kind }
                if matches!(kind.as_ref(), VariantError::AlreadyExists { .. })
        ),
        "expected AlreadyExists, got {dup:?}"
    );

    // Edit with wrong revision fails with `RevisionMismatch`.
    let patch = compile_patch("_.variants.alpha", &json!({"set": {"priority": 9}}));
    let stale = store
        .commit(
            &ds,
            req(
                "t3",
                vec![VariantAction::DefinitionEdit {
                    id: vid.clone(),
                    patch: patch.clone(),
                    if_revision: Some("wrong".parse().unwrap()),
                }],
            ),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &stale,
            CommitError::Variant { index: 0, kind }
                if matches!(kind.as_ref(), VariantError::RevisionMismatch { .. })
        ),
        "expected RevisionMismatch, got {stale:?}"
    );

    // Edit with matching revision succeeds.
    store
        .commit(
            &ds,
            req(
                "t4",
                vec![VariantAction::DefinitionEdit {
                    id: vid.clone(),
                    patch,
                    if_revision: Some("t1".parse().unwrap()),
                }],
            ),
        )
        .await
        .unwrap();
    let edited = read_doc(&store, &ds, "_.variants.alpha").await.unwrap();
    assert_eq!(edited.get("priority").and_then(Value::as_f64), Some(9.0));

    // Delete succeeds; deleting again fails with `NotFound`.
    store
        .commit(
            &ds,
            req(
                "t5",
                vec![VariantAction::DefinitionDelete {
                    id: vid.clone(),
                    if_revision: Some("t4".parse().unwrap()),
                }],
            ),
        )
        .await
        .unwrap();
    assert!(read_doc(&store, &ds, "_.variants.alpha").await.is_none());

    let missing = store
        .commit(
            &ds,
            req(
                "t6",
                vec![VariantAction::DefinitionDelete {
                    id: vid,
                    if_revision: None,
                }],
            ),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &missing,
            CommitError::Variant { index: 0, kind }
                if matches!(kind.as_ref(), VariantError::NotFound { .. })
        ),
        "expected NotFound, got {missing:?}"
    );
}
