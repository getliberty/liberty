//! Store-level write-grant checks across locked document actions, variant
//! actions, same-transaction query selection overlays, and `system.group`
//! protection even under `WriteGrants::allow_all()`.

use std::collections::BTreeMap;

use liberty_core::{AclMode, DatasetScope, EvaluationMemory, Permission, api_version};
use liberty_mutate::{Action, ArrayKeys, Conditions, Document, IfExists, VariantAction};
use liberty_store::{
    ActionBatch, Author, CommitBody, CommitError, CommitMode, CommitRequest, DatasetHandle,
    FetchRequest, Fetched, MutationBatch, NewProject, ReadAccess, ReadGrant, RequestedId, Store,
    StoreError, VariantBatch, WriteGrants,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture;

async fn setup(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
    commit_retries: u8,
) -> (Store, DatasetHandle) {
    let mut opts = fixture::OPTIONS;
    opts.write.commit_retries = commit_retries;
    let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), opts).unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            "p1".parse().unwrap(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let ds = store.dataset(&scope).await.unwrap();
    (store, ds)
}

async fn read_doc(store: &Store, ds: &DatasetHandle, id: &str) -> Option<Value> {
    let req = FetchRequest {
        ids: vec![RequestedId::Document(id.parse().unwrap())],
        include_all_versions: false,
    };
    let mut rows = store
        .fetch_in(&ds.scope, &req, |_| ReadAccess::All)
        .await
        .unwrap();
    match rows.pop()? {
        Fetched::Found { body, .. } => Some(body.as_json().parse().unwrap()),
        Fetched::Omitted { .. } => None,
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn locked_actions_and_variants_enforce_write_grants(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // `commit_retries = 0` forces `commit_locked` for family-locking batches.
    let (store, ds) = setup(pool, &connect, 0).await;
    let article_only = fixture::filter_grant(r#"_type == "article""#);
    let grants = WriteGrants::new(article_only.clone(), article_only, ReadGrant::deny_all());

    // Locked document action creating a non-article draft is denied.
    let doc = Document::from_client(r#"{"_id":"drafts.sec-1","_type":"secret"}"#.parse().unwrap())
        .unwrap();
    let action_res = store
        .commit(
            &ds,
            CommitRequest {
                txn: "t-act-deny".parse().unwrap(),
                author: Author::new("u1"),
                body: CommitBody::Actions(ActionBatch::new(vec![Action::Create {
                    published: "sec-1".parse().unwrap(),
                    document: doc,
                    if_exists: IfExists::Fail,
                }])),
                mode: CommitMode::Commit,
                array_keys: ArrayKeys::AsSent,
                api_version: api_version!(2025, 8, 18),
                selection_memory: EvaluationMemory::DEFAULT,
                write_grants: grants.clone(),
                selection_access: ReadAccess::All,
            },
        )
        .await;
    assert!(
        matches!(
            action_res,
            Err(CommitError::PermissionDenied {
                id: Some(ref id),
                permission: Some(Permission::Create),
                ..
            }) if id.to_string() == "drafts.sec-1"
        ),
        "expected locked action denial, got {action_res:?}"
    );
    assert!(read_doc(&store, &ds, "drafts.sec-1").await.is_none());

    // Locked variant definition creation (`_type: system.variant`) is denied for `article_only`.
    let conditions =
        Conditions::try_from_map(BTreeMap::from([("locale".to_owned(), "en".to_owned())])).unwrap();
    let var_res = store
        .commit(
            &ds,
            CommitRequest {
                txn: "t-var-deny".parse().unwrap(),
                author: Author::new("u1"),
                body: CommitBody::Variant(VariantBatch::new(vec![
                    VariantAction::DefinitionCreate {
                        id: "var-en".parse().unwrap(),
                        conditions,
                        priority: 0,
                        metadata: None,
                    },
                ])),
                mode: CommitMode::Commit,
                array_keys: ArrayKeys::AsSent,
                api_version: api_version!(2025, 8, 18),
                selection_memory: EvaluationMemory::DEFAULT,
                write_grants: grants,
                selection_access: ReadAccess::All,
            },
        )
        .await;
    assert!(
        matches!(
            var_res,
            Err(CommitError::PermissionDenied {
                id: Some(ref id),
                permission: Some(Permission::Create),
                ..
            }) if id.to_string() == "_.variants.var-en"
        ),
        "expected variant action denial, got {var_res:?}"
    );
    assert!(read_doc(&store, &ds, "_.variants.var-en").await.is_none());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn selection_overlay_respects_read_access(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (store, ds) = setup(pool, &connect, 3).await;
    let public_read = ReadAccess::Granted(fixture::filter_grant(r#"_type == "public""#));

    // Single transaction creates a `public` doc and a `secret` doc, then patches `*[]`.
    // Even in the same transaction's Overlay, `selection_access` must hide `secret`.
    let Value::Array(items) = r#"[
        {"create":{"_id":"pub-1","_type":"public","tag":"init"}},
        {"create":{"_id":"sec-1","_type":"secret","tag":"init"}},
        {"patch":{"query":"*[]","set":{"tag":"selected"}}}
    ]"#
    .parse()
    .unwrap() else {
        panic!("expected array");
    };
    store
        .commit(
            &ds,
            CommitRequest {
                txn: "t-overlay".parse().unwrap(),
                author: Author::new("u1"),
                body: CommitBody::Mutations(MutationBatch::decode(items).unwrap()),
                mode: CommitMode::Commit,
                array_keys: ArrayKeys::AsSent,
                api_version: api_version!(2025, 2, 19),
                selection_memory: EvaluationMemory::DEFAULT,
                write_grants: WriteGrants::allow_all(),
                selection_access: public_read,
            },
        )
        .await
        .unwrap();

    assert_eq!(
        read_doc(&store, &ds, "pub-1")
            .await
            .unwrap()
            .get("tag")
            .and_then(Value::as_str),
        Some("selected")
    );
    assert_eq!(
        read_doc(&store, &ds, "sec-1")
            .await
            .unwrap()
            .get("tag")
            .and_then(Value::as_str),
        Some("init")
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn system_group_write_rejected_even_for_allow_all(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, ds) = setup(pool, &connect, 3).await;
    for (txn, json) in [
        (
            "t-sg-1",
            r#"[{"create":{"_id":"_.groups.editor","_type":"system.group"}}]"#,
        ),
        ("t-sg-2", r#"[{"delete":{"id":"_.groups.viewer"}}]"#),
        (
            "t-sg-3",
            r#"[{"create":{"_id":"_.groups.tmp","_type":"system.group"}},{"delete":{"id":"_.groups.tmp"}}]"#,
        ),
    ] {
        let Value::Array(items) = json.parse().unwrap() else {
            panic!("expected array");
        };
        let err = store
            .commit(
                &ds,
                CommitRequest {
                    txn: txn.parse().unwrap(),
                    author: Author::new("admin"),
                    body: CommitBody::Mutations(MutationBatch::decode(items).unwrap()),
                    mode: CommitMode::Commit,
                    array_keys: ArrayKeys::AsSent,
                    api_version: api_version!(2025, 2, 19),
                    selection_memory: EvaluationMemory::DEFAULT,
                    write_grants: WriteGrants::allow_all(),
                    selection_access: ReadAccess::All,
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, CommitError::Store(StoreError::InvalidDocument { .. })),
            "{txn}: expected InvalidDocument for system.group write, got {err:?}"
        );
    }
}
