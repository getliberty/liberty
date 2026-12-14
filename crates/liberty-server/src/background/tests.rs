//! Unit and Postgres-backed tests for [`BackgroundWorkers`].

mod release;
mod telemetry;

use std::sync::Arc;
use std::time::Duration;

use liberty_core::{AclMode, DatasetScope, Limits, ProjectId, UserId};
use liberty_store::{
    DEFAULT_ORGANIZATION, DocumentBody, ManageCatalog, NewProject, NewUser, ScopeGrants, Store,
    StoreOptions, SystemClock,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::watch;

use super::*;

#[tokio::test]
async fn shutdown_aborts_straggler_after_grace_and_isolates_panics() {
    let (stop, rx) = watch::channel(false);
    let mut clean_stop = ShutdownSignal::new(rx);
    let workers = BackgroundWorkers {
        stop,
        workers: vec![
            spawn_named(WorkerKind::HISTORY_MAINTENANCE, async move {
                clean_stop.wait().await;
            }),
            spawn_named(WorkerKind::TOKEN_LAST_USED, async move {
                panic!("simulated worker panic");
            }),
            spawn_named(WorkerKind::BLOB_GC, async move {
                std::future::pending::<()>().await;
            }),
        ],
    };

    let grace = Duration::from_millis(80);
    let started = Instant::now();
    let report = workers.shutdown(grace).await;
    assert!(started.elapsed() >= grace, "the straggler got its grace");
    assert_eq!(report.abnormal, [WorkerKind::TOKEN_LAST_USED]);
    assert_eq!(report.aborted, [WorkerKind::BLOB_GC]);
}

async fn seed_editor_dataset(store: &Store) -> (ProjectId, DatasetScope, UserId) {
    let project: ProjectId = "p1".parse().expect("project id");
    let new_project = NewProject {
        id: project.clone(),
        display_name: "Test".to_owned(),
        organization: DEFAULT_ORGANIZATION.to_owned(),
        features: Vec::new(),
    };
    store
        .catalog()
        .upsert_project(&new_project)
        .await
        .expect("upsert project");
    let scope = DatasetScope {
        project: project.clone(),
        dataset: "d1".parse().expect("dataset name"),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "u-editor")
        .await
        .expect("create dataset");
    let user_id: UserId = "u-editor".parse().expect("user id");
    let user = NewUser {
        id: &user_id,
        email: "editor@example.test",
        name: "Editor",
        password_hash: None,
    };
    store.access().users().create(user).await.expect("user");
    store
        .access()
        .memberships()
        .upsert(&project, &user_id, "editor")
        .await
        .expect("membership");
    (project, scope, user_id)
}

#[sqlx::test(migrations = false)]
async fn background_dataset_purge_worker_drains_tombstoned_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = pool
        .clone()
        .connect_with(connect.clone())
        .await
        .expect("connect raw pool");
    let store =
        Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).expect("build store");
    store.migrate().await.expect("migrate");
    let (_project, scope, _user_id) = seed_editor_dataset(&store).await;
    let handle = store.dataset(&scope).await.expect("dataset handle");
    let docs: Vec<Result<DocumentBody, std::convert::Infallible>> = (1..=4)
        .map(|i| {
            Ok(DocumentBody::from_json(format!(
                r#"{{"_id":"doc-{i}","_type":"post","title":"Post {i}"}}"#
            ))
            .expect("valid json"))
        })
        .collect();
    store
        .import(&handle, docs, "u-editor")
        .await
        .expect("import");

    let issuer = store.manage().scope_issuer().expect("scope issuer");
    let mut tx = store.manage().begin().await.expect("begin manage tx");
    let all = ManageCatalog::resolve_scope(&issuer, &mut tx, &ScopeGrants::instance())
        .await
        .expect("resolve scope");
    ManageCatalog::delete_dataset(&mut tx, &all, &scope)
        .await
        .expect("tombstone dataset");
    tx.commit().await.expect("commit tombstone");

    let workers = BackgroundWorkers::start(BackgroundConfig {
        store: store.clone(),
        limits: Limits::DEFAULT,
        tokens: None,
        access: None,
        cors: None,
        blob_gc: None,
        gc_telemetry: None,
        metrics: None,
        clock: Arc::new(SystemClock),
        webhooks: None,
        key_rewrap: None,
        audit_prune: None,
    });
    assert_eq!(workers.worker_count(), 4);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining: i64 =
            sqlx::query_scalar("SELECT count(*) FROM datasets WHERE deleted_at IS NOT NULL")
                .fetch_one(&raw)
                .await
                .expect("count tombstoned datasets");
        if remaining == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "DatasetPurgeWorker did not purge tombstoned dataset within 5s"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let docs_left: i64 = sqlx::query_scalar("SELECT count(*) FROM documents")
        .fetch_one(&raw)
        .await
        .expect("count documents");
    assert_eq!(docs_left, 0);

    let report = workers.shutdown(Limits::DEFAULT.http.shutdown_grace).await;
    assert_eq!(report, WorkersShutdown::default());
}
