//! History read benchmarks:
//! - **HB2**: `documents/<id>?revision=<rev>` 5,000 revisions back on a 10 KB document.
//! - **HB3**: `documents/<id>?time=<t>` before 5,000 writes of one family.
//! - **EB1**: `events/documents/<id>` `limit=100` on a family of 10,000 writes.
//!
//! Requires `DATABASE_URL` (`eval "$(cargo xtask testdb env)"`).

mod seed;

use std::io::Write as _;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_core::{AclMode, DatasetScope, DocumentId, Limits, Timestamp};
use liberty_store::{
    DatabaseUrl, DatasetHandle, EventsRequest, HistoryPoint, NewProject, PushdownMode, ReadAccess,
    Store, StoreConfig, StoreOptions, run_history_maintenance_once,
};
use liberty_value::Value;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection as _, PgConnection, PgPool};

struct Fixture {
    store: Store,
    pool: PgPool,
    admin_url: String,
    hb2_ds: DatasetHandle,
    hb3_ds: DatasetHandle,
    eb1_ds: DatasetHandle,
    hb3_before_first: Timestamp,
}

async fn recreate_bench_db(admin_url: &str) -> String {
    let base: PgConnectOptions = admin_url.parse().expect("valid DATABASE_URL");
    let mut admin = PgConnection::connect_with(&base)
        .await
        .expect("connect admin");
    sqlx::query("DROP DATABASE IF EXISTS liberty_bench_history WITH (FORCE)")
        .execute(&mut admin)
        .await
        .expect("drop bench db");
    sqlx::query("CREATE DATABASE liberty_bench_history")
        .execute(&mut admin)
        .await
        .expect("create bench db");
    admin.close().await.expect("close admin");
    let (prefix, _) = admin_url.rsplit_once('/').expect("DATABASE_URL has /db");
    format!("{prefix}/liberty_bench_history")
}

async fn create_dataset(store: &Store, name: &str) -> DatasetHandle {
    let scope = DatasetScope {
        project: "benchproj".parse().expect("p"),
        dataset: name.parse().expect("d"),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "u1")
        .await
        .expect("create ds");
    store.dataset(&scope).await.expect("resolve ds")
}

async fn setup() -> Fixture {
    let admin_url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let bench_url = recreate_bench_db(&admin_url).await;
    let store = Store::connect(StoreConfig {
        database_url: DatabaseUrl::new(bench_url.clone()),
        max_connections: 8,
        acquire_timeout: Duration::from_secs(10),
        options: StoreOptions {
            statement_timeout: Duration::from_secs(30),
            idle_in_transaction_timeout: Duration::from_secs(30),
            pushdown: PushdownMode::On,
            scan: Limits::DEFAULT.scan,
            write: Limits::DEFAULT.write,
            history: Limits::DEFAULT.history,
        },
    })
    .await
    .expect("connect store");
    store.migrate().await.expect("migrate bench db");
    let pool = PgPool::connect(&bench_url)
        .await
        .expect("connect bench pool");
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            "benchproj".parse().expect("project"),
            "Bench".to_owned(),
        ))
        .await
        .expect("upsert project");
    let hb2_ds = create_dataset(&store, "hb2").await;
    let hb3_ds = create_dataset(&store, "hb3").await;
    let eb1_ds = create_dataset(&store, "eb1").await;
    seed::seed_hb2(&pool, hb2_ds.id).await;
    let hb3_before_first = seed::seed_family_writes(&pool, hb3_ds.id, seed::HB3_WRITES).await;
    seed::seed_family_writes(&pool, eb1_ds.id, seed::EB1_WRITES).await;
    sqlx::query(
        "VACUUM ANALYZE public.txn_docs, public.txn_index, public.txn_log, public.documents",
    )
    .execute(&pool)
    .await
    .expect("vacuum analyze");
    Fixture {
        store,
        pool,
        admin_url,
        hb2_ds,
        hb3_ds,
        eb1_ds,
        hb3_before_first,
    }
}

async fn sample_hb2(f: &Fixture, ids: &[DocumentId], point: &HistoryPoint) -> [f64; 3] {
    let mut samples = Vec::with_capacity(30);
    for _ in 0..30 {
        let start = Instant::now();
        let docs = f
            .store
            .documents_at(&f.hb2_ds, ReadAccess::All, ids, point)
            .await
            .expect("hb2");
        assert_eq!(docs.len(), 1);
        samples.push(start.elapsed());
    }
    samples.sort();
    [
        samples[15].as_secs_f64() * 1e3,
        samples[28].as_secs_f64() * 1e3,
        samples[29].as_secs_f64() * 1e3,
    ]
}

async fn report_diagnostics(f: &Fixture) {
    let ids = vec!["article-hb2".parse::<DocumentId>().expect("doc id")];
    let point = HistoryPoint::Revision("hb2-00001".parse().expect("rev"));
    let before = f
        .store
        .documents_at(&f.hb2_ds, ReadAccess::All, &ids, &point)
        .await
        .expect("hb2 parity");
    assert_eq!(
        before[0].get("_rev").and_then(Value::as_str),
        Some("hb2-00001")
    );
    let no_snap = sample_hb2(f, &ids, &point).await;

    let build_start = Instant::now();
    let mut written = 0_u64;
    loop {
        let report = run_history_maintenance_once(&f.store, Limits::DEFAULT.history)
            .await
            .expect("build snapshots");
        written += report.snapshots_written;
        if !report.has_more {
            break;
        }
    }
    let build_ms = build_start.elapsed().as_secs_f64() * 1e3;
    sqlx::query("VACUUM ANALYZE public.history_snapshots")
        .execute(&f.pool)
        .await
        .expect("vacuum snapshots");

    let after = f
        .store
        .documents_at(&f.hb2_ds, ReadAccess::All, &ids, &point)
        .await
        .expect("hb2 parity after snapshots");
    assert_eq!(
        before[0].to_json_string(),
        after[0].to_json_string(),
        "snapshot walk must match full rollback verbatim"
    );
    let with_snap = sample_hb2(f, &ids, &point).await;
    let exact_point = HistoryPoint::Revision("hb2-00200".parse().expect("rev"));
    let exact_snap = sample_hb2(f, &ids, &exact_point).await;

    let mut err = std::io::stderr().lock();
    writeln!(
        err,
        "[HB2 no-snapshots 5000-rev 10KB] p50={:.2}ms p95={:.2}ms p99={:.2}ms\n\
         [HB2 snapshot_every=200 build] snapshots={written} elapsed={build_ms:.2}ms\n\
         [HB2 with-snapshots worst-case 199-rev] p50={:.2}ms p95={:.2}ms p99={:.2}ms\n\
         [HB2 with-snapshots exact-hit 0-rev] p50={:.2}ms p95={:.2}ms p99={:.2}ms",
        no_snap[0],
        no_snap[1],
        no_snap[2],
        with_snap[0],
        with_snap[1],
        with_snap[2],
        exact_snap[0],
        exact_snap[1],
        exact_snap[2],
    )
    .expect("write hb2 diagnostics");
    let sql = include_str!("../../src/history/last_writes_time.sql");
    let explain: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS) {sql}"
    )))
    .bind(f.hb3_ds.id)
    .bind(vec!["hot".to_owned(), "drafts.hot".to_owned()])
    .bind(f.hb3_before_first.to_offset_date_time())
    .fetch_all(&f.pool)
    .await
    .expect("explain hb3");
    writeln!(err, "[HB3 EXPLAIN]\n{}", explain.join("\n")).expect("write hb3 explain");
}

fn benches(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("rt");
    let f = rt.block_on(setup());
    rt.block_on(report_diagnostics(&f));
    let hb2_ids = vec!["article-hb2".parse::<DocumentId>().expect("id")];
    let hb2_point = HistoryPoint::Revision("hb2-00001".parse().expect("rev"));
    let hb3_ids: Vec<DocumentId> = ["hot", "drafts.hot"]
        .iter()
        .map(|s| s.parse().expect("id"))
        .collect();
    let hb3_point = HistoryPoint::Time(f.hb3_before_first);
    let eb1_req = EventsRequest {
        id: "hot".parse().expect("id"),
        limit: NonZeroUsize::new(100).expect("nz"),
        before: None,
    };
    let hb3_docs = rt
        .block_on(
            f.store
                .documents_at(&f.hb3_ds, ReadAccess::All, &hb3_ids, &hb3_point),
        )
        .expect("hb3");
    assert!(hb3_docs.is_empty());
    let eb1_page = rt
        .block_on(
            f.store
                .document_events(&f.eb1_ds, ReadAccess::All, &eb1_req),
        )
        .expect("eb1");
    assert_eq!(eb1_page.events.len(), 100);

    let mut group = c.benchmark_group("history");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(5));
    group.bench_function("hb2_rollback_5000_revs_10kb", |b| {
        b.to_async(&rt).iter(|| async {
            let docs = f
                .store
                .documents_at(&f.hb2_ds, ReadAccess::All, &hb2_ids, &hb2_point)
                .await
                .expect("hb2");
            assert_eq!(docs.len(), 1);
        });
    });
    group.bench_function("hb3_time_before_5000_writes", |b| {
        b.to_async(&rt).iter(|| async {
            let docs = f
                .store
                .documents_at(&f.hb3_ds, ReadAccess::All, &hb3_ids, &hb3_point)
                .await
                .expect("hb3");
            assert!(docs.is_empty());
        });
    });
    group.bench_function("eb1_events_page_100_of_10000", |b| {
        b.to_async(&rt).iter(|| async {
            let page = f
                .store
                .document_events(&f.eb1_ds, ReadAccess::All, &eb1_req)
                .await
                .expect("eb1");
            assert_eq!(page.events.len(), 100);
        });
    });
    group.finish();

    rt.block_on(async {
        f.pool.close().await;
        drop(f.store);
        let base: PgConnectOptions = f.admin_url.parse().expect("admin url");
        let mut admin = PgConnection::connect_with(&base)
            .await
            .expect("connect admin");
        sqlx::query("DROP DATABASE IF EXISTS liberty_bench_history WITH (FORCE)")
            .execute(&mut admin)
            .await
            .expect("drop bench db");
    });
}

criterion_group!(history, benches);
criterion_main!(history);
