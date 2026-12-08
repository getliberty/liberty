//! Release publish (optimistic) and locked-limit (`commit_locked_limit`)
//! per-document write-grant enforcement tests (M5 Task G2b; Review Focus #1).

use liberty_core::{
    AclMode, DatasetScope, EvaluationMemory, Permission, ReleaseLimits, api_version,
};
use liberty_mutate::{ArrayKeys, ReleaseAction, ReleaseIfExists};
use liberty_store::{
    Author, CommitBody, CommitError, CommitMode, CommitRequest, DatasetHandle, FetchRequest,
    Fetched, MutationBatch, NewProject, ReadAccess, ReadGrant, ReleaseBatch, RequestedId, Store,
    WriteGrants,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture;

async fn setup(pool: PgPoolOptions, connect: &PgConnectOptions) -> (Store, DatasetHandle) {
    let store =
        Store::from_pool(pool.connect_lazy_with(connect.clone()), fixture::OPTIONS).unwrap();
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

async fn commit_mutations(
    store: &Store,
    ds: &DatasetHandle,
    txn: &str,
    mutations: &str,
    grants: WriteGrants,
) -> Result<(), CommitError> {
    let Value::Array(items) = mutations.parse().unwrap() else {
        panic!("expected JSON array");
    };
    store
        .commit(
            ds,
            CommitRequest {
                txn: txn.parse().unwrap(),
                author: Author::new("u1"),
                body: CommitBody::Mutations(MutationBatch::decode(items).unwrap()),
                mode: CommitMode::Commit,
                array_keys: ArrayKeys::AsSent,
                api_version: api_version!(2025, 2, 19),
                selection_memory: EvaluationMemory::DEFAULT,
                write_grants: grants,
                selection_access: ReadAccess::All,
            },
        )
        .await
        .map(drop)
}

async fn commit_release(
    store: &Store,
    ds: &DatasetHandle,
    txn: &str,
    actions: Vec<ReleaseAction>,
    grants: WriteGrants,
) -> Result<(), CommitError> {
    store
        .commit(
            ds,
            CommitRequest {
                txn: txn.parse().unwrap(),
                author: Author::new("u1"),
                body: CommitBody::Release(ReleaseBatch::new(actions)),
                mode: CommitMode::Commit,
                array_keys: ArrayKeys::AsSent,
                api_version: api_version!(2025, 2, 19),
                selection_memory: EvaluationMemory::DEFAULT,
                write_grants: grants,
                selection_access: ReadAccess::All,
            },
        )
        .await
        .map(drop)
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
async fn release_publish_checks_update_on_every_version(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, ds) = setup(pool, &connect).await;
    let admin = WriteGrants::allow_all();

    commit_mutations(
        &store,
        &ds,
        "t-seed",
        r#"[
            {"create":{"_id":"art-1","_type":"article","title":"old-art"}},
            {"create":{"_id":"sec-1","_type":"secret","title":"old-sec"}}
        ]"#,
        admin.clone(),
    )
    .await
    .unwrap();
    commit_release(
        &store,
        &ds,
        "t-rel",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
        admin.clone(),
    )
    .await
    .unwrap();
    commit_mutations(
        &store,
        &ds,
        "t-vers",
        r#"[
            {"create":{"_id":"versions.r1.art-1","_type":"article","title":"new-art"}},
            {"create":{"_id":"versions.r1.sec-1","_type":"secret","title":"new-sec"}}
        ]"#,
        admin,
    )
    .await
    .unwrap();

    // Caller may update `article`, releases, and versions, NOT `secret`.
    let grant = fixture::filter_grant(
        r#"_type == "article" || _id in path("_.releases.**") || _id in path("versions.**")"#,
    );
    let article_only = WriteGrants::new(grant.clone(), grant, ReadGrant::deny_all());

    let denied = commit_release(
        &store,
        &ds,
        "t-pub-denied",
        vec![ReleaseAction::Publish {
            release: "r1".parse().unwrap(),
            if_revision: None,
        }],
        article_only,
    )
    .await;
    assert!(
        matches!(
            denied,
            Err(CommitError::PermissionDenied {
                id: Some(ref id),
                permission: Some(Permission::Update),
                ..
            }) if id.to_string() == "sec-1"
        ),
        "expected PermissionDenied on sec-1, got {denied:?}"
    );

    // Atomic: NOTHING changed — `art-1` and `sec-1` untouched, versions intact, release active.
    assert_eq!(
        read_doc(&store, &ds, "art-1")
            .await
            .unwrap()
            .get("title")
            .and_then(Value::as_str),
        Some("old-art")
    );
    assert_eq!(
        read_doc(&store, &ds, "sec-1")
            .await
            .unwrap()
            .get("title")
            .and_then(Value::as_str),
        Some("old-sec")
    );
    assert!(read_doc(&store, &ds, "versions.r1.art-1").await.is_some());
    assert!(read_doc(&store, &ds, "versions.r1.sec-1").await.is_some());
    assert_eq!(
        read_doc(&store, &ds, "_.releases.r1")
            .await
            .unwrap()
            .get("state")
            .and_then(Value::as_str),
        Some("active")
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn locked_release_commit_enforces_write_grants(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (base_store, ds) = setup(pool, &connect).await;
    // Configuring `max_releases_per_dataset` forces `commit_locked_limit` on Create/Import.
    let store = base_store.with_release_limits(ReleaseLimits {
        max_releases_per_dataset: Some(5),
        ..ReleaseLimits::DEFAULT
    });

    // Contributor-style grants: `drafts.** || versions.**` only — CANNOT create `_.releases.r1`.
    let draft_only =
        fixture::filter_grant(r#"_id in path("drafts.**") || _id in path("versions.**")"#);
    let contributor = WriteGrants::new(draft_only.clone(), draft_only, ReadGrant::deny_all());

    let denied_create = commit_release(
        &store,
        &ds,
        "t-locked-create",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
        contributor.clone(),
    )
    .await;
    assert!(
        matches!(
            denied_create,
            Err(CommitError::PermissionDenied {
                id: Some(ref id),
                permission: Some(Permission::Create),
                ..
            }) if id.to_string() == "_.releases.r1"
        ),
        "expected locked Create to enforce write grants, got {denied_create:?}"
    );
    assert!(read_doc(&store, &ds, "_.releases.r1").await.is_none());

    // Locked `Import` must also enforce write grants.
    let import_doc: Value = r#"{"_id":"_.releases.r2","_type":"system.release","name":"r2","state":"active","metadata":{"releaseType":"undecided"}}"#
        .parse()
        .unwrap();
    let denied_import = commit_release(
        &store,
        &ds,
        "t-locked-import",
        vec![ReleaseAction::Import {
            release: "r2".parse().unwrap(),
            document: import_doc,
            if_exists: ReleaseIfExists::Fail,
        }],
        contributor,
    )
    .await;
    assert!(
        matches!(denied_import, Err(CommitError::PermissionDenied { .. })),
        "expected locked Import to enforce write grants, got {denied_import:?}"
    );
    assert!(read_doc(&store, &ds, "_.releases.r2").await.is_none());

    // Allowed caller succeeds through the same locked-limit path.
    commit_release(
        &store,
        &ds,
        "t-locked-ok",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
        WriteGrants::allow_all(),
    )
    .await
    .unwrap();
    assert!(read_doc(&store, &ds, "_.releases.r1").await.is_some());
}
