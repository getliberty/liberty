//! Schedule through the API and drive the supervised worker with a test clock.

use liberty_api::AppState;
use liberty_assets::{BlobConfig, GcPolicy};
use liberty_auth::{DevToken, DevTokenAuthenticator, User};
use liberty_core::{Clock, ReleaseLimits};
use liberty_store::{FetchRequest, Fetched, ReadAccess, RequestedId, StoreOptions};

use super::*;

/// Lead time for the test release: far enough ahead that scheduling it never
/// publishes at once, however slow the machine.
const SCHEDULE_LEAD: time::Duration = time::Duration::hours(1);

/// A wall clock past [`SCHEDULE_LEAD`], so the scheduled test release is due.
struct AfterScheduleClock;

impl Clock for AfterScheduleClock {
    fn now(&self) -> time::OffsetDateTime {
        time::OffsetDateTime::now_utc() + SCHEDULE_LEAD * 2
    }
}

async fn fetch_doc(store: &Store, scope: &DatasetScope, id: &str) -> Option<String> {
    let req = FetchRequest {
        ids: vec![RequestedId::parse(id)],
        include_all_versions: false,
    };
    store
        .fetch_in(scope, &req, |_| ReadAccess::All)
        .await
        .expect("fetch_in")
        .into_iter()
        .find_map(|f| match f {
            Fetched::Found { body, .. } => Some(body.as_json().to_owned()),
            Fetched::Omitted { .. } => None,
        })
}

async fn schedule_test_release(store: &Store, project: &ProjectId, user_id: &UserId) {
    let raw_token = "sk-bg-unit-test-token-0123456789abcdef";
    let token = DevToken::new(raw_token.to_owned()).expect("dev token");
    let user = User::dev(user_id.as_str(), "Editor", "editor@example.test", "test");
    let auth = Arc::new(DevTokenAuthenticator::new(
        &token,
        user,
        [project.clone()].into(),
    ));
    let state = AppState::builder(store.clone(), auth)
        .limits(liberty_testkit::TEST_LIMITS)
        .build()
        .expect("app state");
    let api = liberty_testkit::spawn_server(state).await;
    let publish_at = (time::OffsetDateTime::now_utc() + SCHEDULE_LEAD)
        .format(&time::format_description::well_known::Rfc3339)
        .expect("format rfc3339");
    let auth_header = format!("Bearer {raw_token}");
    let headers = [
        ("content-type", "application/json"),
        ("authorization", auth_header.as_str()),
    ];
    let steps = [
        serde_json::json!({"actions": [{"actionType": "sanity.action.release.create", "releaseId": "r1"}]}),
        serde_json::json!({"actions": [{
            "actionType": "sanity.action.document.version.create",
            "publishedId": "doc-1",
            "document": {"_id": "versions.r1.doc-1", "_type": "post", "title": "Scheduled Hello"}
        }]}),
        serde_json::json!({"actions": [{
            "actionType": "sanity.action.release.schedule",
            "releaseId": "r1",
            "publishAt": publish_at
        }]}),
    ];
    for step in steps {
        let resp = api
            .send(
                "POST",
                "p1.localhost",
                "/v2025-02-19/data/actions/d1",
                &headers,
                &step.to_string(),
            )
            .await;
        assert_eq!(resp.status, http::StatusCode::OK);
    }
}

#[sqlx::test(migrations = false)]
async fn background_workers_publishes_due_release_and_shuts_down_cleanly(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store =
        Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).expect("build store");
    store.migrate().await.expect("migrate");
    let (project, scope, user_id) = seed_editor_dataset(&store).await;
    schedule_test_release(&store, &project, &user_id).await;
    assert!(fetch_doc(&store, &scope, "doc-1").await.is_none());

    let blobs = BlobConfig::from_url("memory://")
        .expect("memory blob url")
        .connect(Limits::DEFAULT.assets.blob)
        .await
        .expect("connect memory blobs");
    let mut limits = Limits::DEFAULT;
    limits.releases = ReleaseLimits {
        scheduler_period: Duration::from_millis(50),
        ..ReleaseLimits::DEFAULT
    };
    let capture = Arc::new(telemetry::Capture::default());
    let workers = BackgroundWorkers::start(BackgroundConfig {
        store: store.clone(),
        limits,
        tokens: None,
        access: None,
        cors: None,
        blob_gc: Some(BlobGcConfig {
            blobs,
            policy: GcPolicy::from_limits(&limits.check().expect("gc policy")),
        }),
        gc_telemetry: None,
        metrics: Some(WorkerMetrics::new(capture.clone())),
        clock: Arc::new(AfterScheduleClock),
        webhooks: None,
        key_rewrap: None,
        audit_prune: None,
    });
    assert_eq!(workers.worker_count(), 5);

    let deadline = Instant::now() + Duration::from_secs(5);
    let body = loop {
        if let Some(body) = fetch_doc(&store, &scope, "doc-1").await {
            break body;
        }
        assert!(Instant::now() < deadline, "release r1 was not published");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(body.contains("Scheduled Hello"), "{body}");

    let report = workers.shutdown(limits.http.shutdown_grace).await;
    assert_eq!(report, WorkersShutdown::default());
    capture.assert_attempts(&[("published", 1)]);
    capture.assert_database_workers();
}

#[sqlx::test(migrations = false)]
async fn grant_loss_counts_a_failed_attempt_in_a_successful_scheduler_pass(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    let (project, scope, user) = seed_editor_dataset(&store).await;
    schedule_test_release(&store, &project, &user).await;
    assert!(
        store
            .access()
            .memberships()
            .remove(&project, &user)
            .await
            .unwrap()
    );
    let capture = Arc::new(telemetry::Capture::default());
    let mut scheduler = ReleaseSchedulerWorker::new(
        store.clone(),
        ReleaseLimits::DEFAULT,
        Arc::new(RoleScheduledPublishAuthorizer::new(store.clone())),
        Arc::new(AfterScheduleClock),
        Some(WorkerMetrics::new(capture.clone())),
    );
    assert_eq!(scheduler.tick().await.unwrap(), TickOutcome::Idle);
    assert_eq!(scheduler.tick().await.unwrap(), TickOutcome::Idle);
    assert!(fetch_doc(&store, &scope, "doc-1").await.is_none());
    capture.assert_attempts(&[("failed", 1)]);
}
