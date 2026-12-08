//! Management writes in the caller's transaction: a refusal leaves it
//! usable, tombstoned datasets hide their GraphQL APIs, and the audit row
//! commits or rolls back with the change.

use liberty_core::{AclMode, GraphqlTag, KeyColumnBounds, ProjectId};
use liberty_store::{
    AuditActorKind, AuditFrontEnd, AuditRecord, AuditRowOutcome, ManageCatalog, NewDataset,
    StoreError,
};
use serde_json::value::RawValue;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::tenancy::{instance, issuer, world};
use crate::fixture::{scope, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_refusal_leaves_the_transaction_usable(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    let origin = "https://a.example.test";
    ManageCatalog::add_cors_origin(&mut tx, &all, &w.a1, origin, false)
        .await
        .unwrap();
    let again = ManageCatalog::add_cors_origin(&mut tx, &all, &w.a1, origin, false).await;
    assert!(
        matches!(again, Err(StoreError::CorsOriginExists(_))),
        "{again:?}"
    );
    let d1 = scope(w.a1.as_ref(), "d1");
    ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&d1, AclMode::Public, "u1"))
        .await
        .unwrap();
    let taken =
        ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&d1, AclMode::Public, "u1"))
            .await;
    assert!(
        matches!(taken, Err(StoreError::DatasetExists(_))),
        "{taken:?}"
    );
    ManageCatalog::add_cors_origin(&mut tx, &all, &w.a1, "https://b.example.test", true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut conn = store.manage().begin().await.unwrap();
    let origins = ManageCatalog::cors_origins(&mut conn, &all, &w.a1)
        .await
        .unwrap();
    assert_eq!(origins.len(), 2);
    assert_eq!(
        ManageCatalog::datasets(&mut conn, &all, &w.a1)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_tombstoned_dataset_hides_its_graphql_apis(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    let d1 = scope(w.a1.as_ref(), "d1");
    let tag: GraphqlTag = "default".parse().unwrap();
    let spec = RawValue::from_string("{}".to_owned()).unwrap();
    ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&d1, AclMode::Public, "u1"))
        .await
        .unwrap();
    ManageCatalog::deploy_graphql_api(&mut tx, &all, &d1, &tag, "gen3", false, &spec)
        .await
        .unwrap();
    ManageCatalog::delete_dataset(&mut tx, &all, &d1)
        .await
        .unwrap();
    let listed = ManageCatalog::graphql_apis(&mut tx, &all, &w.a1)
        .await
        .unwrap();
    assert!(listed.is_empty(), "{listed:?}");
    let one = ManageCatalog::graphql_api(&mut tx, &all, &d1, &tag).await;
    assert!(
        matches!(one, Err(StoreError::DatasetNotFound(_))),
        "{one:?}"
    );
    let redeploy =
        ManageCatalog::deploy_graphql_api(&mut tx, &all, &d1, &tag, "gen3", false, &spec).await;
    assert!(
        matches!(redeploy, Err(StoreError::DatasetNotFound(_))),
        "{redeploy:?}"
    );
}

fn record(command: &str) -> AuditRecord<'_> {
    AuditRecord {
        actor_kind: AuditActorKind::Robot,
        actor_id: "r1",
        front_end: AuditFrontEnd::Http,
        request_id: Some("req-1"),
        organization: None,
        project: None,
        command,
        target: "p1",
        outcome: AuditRowOutcome::Applied,
        change: None,
    }
}

async fn commands(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT command FROM audit_events ORDER BY event_id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_audit_row_commits_or_rolls_back_with_its_call(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    ManageCatalog::record_audit(&issuer, &mut tx, &record("rolled.back"))
        .await
        .unwrap();
    drop(tx);
    let mut tx = store.manage().begin().await.unwrap();
    let change = RawValue::from_string(r#"{"after":{"acl":"public"}}"#.to_owned()).unwrap();
    let id = ManageCatalog::record_audit(
        &issuer,
        &mut tx,
        &AuditRecord {
            change: Some(&change),
            project: Some(&"p1".parse().unwrap()),
            ..record("dataset.edit")
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(commands(&raw).await, ["dataset.edit"]);
    let (project, stored): (Option<String>, String) =
        sqlx::query_as("SELECT project_id, change::text FROM audit_events WHERE event_id = $1")
            .bind(uuid::Uuid::from(id))
            .fetch_one(&raw)
            .await
            .unwrap();
    assert_eq!(
        (project.as_deref(), stored.as_str()),
        (Some("p1"), change.get())
    );
    for refused in [
        "UPDATE audit_events SET command = 'x'",
        "DELETE FROM audit_events",
    ] {
        let outcome = sqlx::query(refused).execute(&raw).await;
        assert!(outcome.is_err(), "{refused} was allowed");
    }
}

/// An incompressible `https://` origin of `total` bytes (60-byte `[a-z0-9]`
/// labels separated by `.`), so PostgreSQL cannot shrink the B-tree key with
/// TOAST compression.
fn incompressible_origin(total: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut out = String::from("https://");
    let mut in_label = 0usize;
    while out.len() < total {
        if in_label == 60 && out.len() + 2 <= total {
            out.push('.');
            in_label = 0;
            continue;
        }
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(char::from(ALPHABET[usize::try_from(state % 36).unwrap()]));
        in_label += 1;
    }
    assert_eq!(out.len(), total);
    out
}

/// The widest admitted `(project_id, origin)` key — a 32-byte `ProjectId`
/// and an incompressible origin of `KeyColumnBounds::MAX_CORS_ORIGIN_BYTES`
/// — inserts into `cors_origins` without hitting PostgreSQL's 2,704-byte
/// B-tree row cap, `ManageCatalog::add_cors_origin` refuses 1 byte past the
/// cap before SQL, and a raw insert of an incompressible 3,000-byte origin
/// hits PostgreSQL's B-tree row cap (audit `manage/unbounded-cors-origin`).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn longest_admitted_cors_origin_fits_the_unique_index(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let project: ProjectId = "p0123456789abcdef0123456789abcde".parse().unwrap();
    assert_eq!(project.as_str().len(), 32);
    sqlx::query(
        "INSERT INTO projects (project_id, organization_id, display_name)
         VALUES ($1, 'default', 'MaxId')",
    )
    .bind(project.as_str())
    .execute(&raw)
    .await
    .unwrap();

    let max = KeyColumnBounds::MAX_CORS_ORIGIN_BYTES;
    let origin = incompressible_origin(max);
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    let over = incompressible_origin(max + 1);
    let refused = ManageCatalog::add_cors_origin(&mut tx, &all, &project, &over, false)
        .await
        .unwrap_err();
    assert!(
        matches!(refused, StoreError::CorsOriginTooLong { len, max: limit } if len == max + 1 && limit == max),
        "{refused:?}"
    );
    let added = ManageCatalog::add_cors_origin(&mut tx, &all, &project, &origin, false)
        .await
        .unwrap();
    assert_eq!(added.origin, origin);
    tx.commit().await.unwrap();

    let mut conn = store.manage().begin().await.unwrap();
    let listed = ManageCatalog::cors_origins(&mut conn, &all, &project)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].origin, origin);

    let too_wide = incompressible_origin(3000);
    let pg_err = sqlx::query(
        "INSERT INTO cors_origins (project_id, origin, allow_credentials)
         VALUES ($1, $2, false)",
    )
    .bind(project.as_str())
    .bind(&too_wide)
    .execute(&raw)
    .await
    .unwrap_err()
    .to_string();
    assert!(pg_err.contains("index row size"), "{pg_err}");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn audit_activity_requires_instance_scope_even_for_own_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use super::tenancy::{in_organization, members};
    use liberty_store::OrganizationStanding;

    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    let grants = members(
        vec![in_organization(&w.a, OrganizationStanding::Administrator)],
        vec![w.a1.clone()],
    );
    let tenant = ManageCatalog::resolve_scope(&issuer, &mut tx, &grants)
        .await
        .unwrap();
    let row = AuditRecord {
        organization: Some(&w.a),
        project: Some(&w.a1),
        outcome: AuditRowOutcome::Failed,
        ..record("private-unrecognized-command")
    };
    let event_id = ManageCatalog::record_audit(&issuer, &mut tx, &row)
        .await
        .unwrap();
    let limit = std::num::NonZeroU8::MIN;
    let catalog = &["project.get"];
    let denied = ManageCatalog::audit_page(&mut tx, &tenant, None, limit, catalog)
        .await
        .unwrap();
    assert!(denied.is_empty());
    let page = ManageCatalog::audit_page(&mut tx, &all, None, limit, catalog)
        .await
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].event_id, event_id);
    assert_eq!(page[0].command, None);
    assert_eq!(page[0].outcome, AuditRowOutcome::Failed);
}
