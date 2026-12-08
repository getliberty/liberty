//! Bench GB1: Studio list query
//! `*[_type == "post"] | order(_updatedAt desc)[0...50]` (drafts perspective)
//! with a non-trivial read grant vs unfiltered (`ReadAccess::All`), plus
//! Postgres 18 `EXPLAIN (ANALYZE, BUFFERS)` plan inspection.
//!
//! Requires `DATABASE_URL` (`eval "$(cargo xtask testdb env)"`).

mod seed;

use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_core::{AclMode, DatasetScope, Limits, Perspective};
use liberty_groq::{
    AttrPath, CompareOp, Constraint, DateTime, Direction, EvalContext, Key, OrderKey, Query,
    Residual, Scalar, ScanRequest, Slice, Value, evaluate, parse,
};
use liberty_store::{
    DatabaseUrl, DatasetHandle, NewProject, PushdownMode, PushdownPlanner, ReadAccess, ScanView,
    SqlPlanner, Store, StoreConfig, StoreOptions,
};
use sqlx::{AssertSqlSafe, PgPool, Row as _};

const STUDIO_LIST_GROQ: &str = r#"*[_type == "post"] | order(_updatedAt desc)[0...50]"#;

struct Fixture {
    store: Store,
    pool: PgPool,
    admin_url: String,
    scope: DatasetScope,
    ds: DatasetHandle,
    query: Arc<Query>,
    grant_status: ReadAccess,
    grant_identity: ReadAccess,
}

async fn setup() -> Fixture {
    let admin_url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let bench_url = seed::recreate_bench_db(&admin_url).await;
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
    let pool = PgPool::connect(&bench_url).await.expect("connect pool");
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            "benchproj".parse().expect("project"),
            "Bench".to_owned(),
        ))
        .await
        .expect("upsert project");
    let scope = DatasetScope {
        project: "benchproj".parse().expect("project"),
        dataset: "gb1".parse().expect("dataset"),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Private, None, "u1")
        .await
        .expect("create ds");
    let ds = store.dataset(&scope).await.expect("resolve ds");
    seed::seed_documents(&store, &ds).await;
    sqlx::query("VACUUM ANALYZE public.documents")
        .execute(&pool)
        .await
        .expect("vacuum analyze");

    let (grant_status, grant_identity) = seed::make_grants();
    Fixture {
        store,
        pool,
        admin_url,
        scope,
        ds,
        query: Arc::new(parse(STUDIO_LIST_GROQ).expect("valid query")),
        grant_status,
        grant_identity,
    }
}

async fn run_list_query(f: &Fixture, access: ReadAccess) -> usize {
    let source = f
        .store
        .open_source(
            &f.scope,
            &Perspective::Drafts,
            Limits::DEFAULT.query.memory,
            |_| access,
        )
        .await
        .expect("open source");
    let query = Arc::clone(&f.query);
    tokio::task::spawn_blocking(move || {
        let cx = EvalContext::new(DateTime::EPOCH);
        match evaluate(&query, &source, &cx).expect("evaluate") {
            Value::Array(items) => items.len(),
            other => panic!("expected array, got {other:?}"),
        }
    })
    .await
    .expect("eval task")
}

async fn explain_plan(
    pool: &PgPool,
    ds_id: i32,
    label: &str,
    access: ReadAccess,
    grant_binds: Option<(&str, &str)>,
) {
    let scan = ScanRequest {
        constraints: vec![Constraint::Compare {
            path: AttrPath::new(vec![Key::from("_type")]),
            op: CompareOp::Eq,
            value: Scalar::String(Arc::from("post")),
        }],
        residual: Residual::None,
        order: vec![OrderKey {
            path: AttrPath::new(vec![Key::from("_updatedAt")]),
            direction: Direction::Desc,
        }],
        slice: Some(Slice { start: 0, end: 50 }),
    };
    let view = ScanView::new(ds_id, &Perspective::Drafts, access);
    let plan = SqlPlanner::default().plan(&scan, &view);
    let mut err = std::io::stderr().lock();
    writeln!(
        err,
        "\n=== EXPLAIN ({label}) [coverage={:?}] ===",
        plan.coverage
    )
    .expect("write stderr");
    writeln!(err, "  SQL: {}", plan.sql()).expect("write stderr");
    let explain_sql = format!("EXPLAIN (ANALYZE, BUFFERS) {}", plan.sql());
    let variants = vec!["drafts".to_owned(), String::new()];
    let prefixes = vec!["drafts.".to_owned(), String::new()];
    let mut query = sqlx::query(AssertSqlSafe(explain_sql)).bind(ds_id);
    if let Some((g_type, g_val)) = grant_binds {
        query = query
            .bind(g_type)
            .bind(g_val)
            .bind(&variants)
            .bind(&prefixes)
            .bind(g_type)
            .bind(g_val);
    } else {
        query = query.bind(&variants).bind(&prefixes);
    }
    query = query.bind("post").bind(50_i64).bind(0_i64);
    let rows = query.fetch_all(pool).await.expect("explain");
    for row in rows {
        let line: String = row.get(0);
        writeln!(err, "  {line}").expect("write stderr");
    }
}

fn percentiles(samples: &mut [f64]) -> (f64, f64, f64) {
    samples.sort_by(f64::total_cmp);
    let last = samples.len() - 1;
    let at = |pct: usize| samples[(last * pct + 50) / 100];
    (at(50), at(95), at(99))
}

async fn interleaved_latencies(f: &Fixture, rounds: usize) {
    assert_eq!(run_list_query(f, ReadAccess::All).await, 50);
    assert_eq!(run_list_query(f, f.grant_status.clone()).await, 50);
    assert_eq!(run_list_query(f, f.grant_identity.clone()).await, 50);

    for _ in 0..10 {
        assert_eq!(run_list_query(f, ReadAccess::All).await, 50);
        assert_eq!(run_list_query(f, f.grant_status.clone()).await, 50);
        assert_eq!(run_list_query(f, f.grant_identity.clone()).await, 50);
    }

    let mut base = Vec::with_capacity(rounds);
    let mut status = Vec::with_capacity(rounds);
    let mut ident = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let t = Instant::now();
        assert_eq!(run_list_query(f, ReadAccess::All).await, 50);
        base.push(t.elapsed().as_secs_f64() * 1e3);

        let t = Instant::now();
        assert_eq!(run_list_query(f, f.grant_status.clone()).await, 50);
        status.push(t.elapsed().as_secs_f64() * 1e3);

        let t = Instant::now();
        assert_eq!(run_list_query(f, f.grant_identity.clone()).await, 50);
        ident.push(t.elapsed().as_secs_f64() * 1e3);
    }

    let (bp50, bp95, bp99) = percentiles(&mut base);
    let (sp50, sp95, sp99) = percentiles(&mut status);
    let (ip50, ip95, ip99) = percentiles(&mut ident);
    let mut err = std::io::stderr().lock();
    writeln!(
        err,
        "\n=== GB1 Interleaved ({rounds} rounds, 10k docs, drafts) ==="
    )
    .expect("write stderr");
    writeln!(
        err,
        "  unfiltered:     p50={bp50:.3}ms p95={bp95:.3}ms p99={bp99:.3}ms"
    )
    .expect("write stderr");
    writeln!(
        err,
        "  status grant:   p50={sp50:.3}ms p95={sp95:.3}ms p99={sp99:.3}ms (p50={:.2}x, p99={:.2}x)",
        sp50 / bp50,
        sp99 / bp99
    )
    .expect("write stderr");
    writeln!(
        err,
        "  identity grant: p50={ip50:.3}ms p95={ip95:.3}ms p99={ip99:.3}ms (p50={:.2}x, p99={:.2}x)",
        ip50 / bp50,
        ip99 / bp99
    )
    .expect("write stderr");
}

fn benches(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let f = rt.block_on(setup());
    rt.block_on(explain_plan(
        &f.pool,
        f.ds.id,
        "unfiltered",
        ReadAccess::All,
        None,
    ));
    rt.block_on(explain_plan(
        &f.pool,
        f.ds.id,
        "status grant",
        f.grant_status.clone(),
        Some(("post", "published")),
    ));
    rt.block_on(explain_plan(
        &f.pool,
        f.ds.id,
        "identity grant",
        f.grant_identity.clone(),
        Some(("post", "u-alice")),
    ));
    rt.block_on(interleaved_latencies(&f, 100));

    let mut group = c.benchmark_group("gb1_studio_list_10k");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(5));
    group.bench_function("unfiltered", |b| {
        b.iter(|| rt.block_on(run_list_query(&f, ReadAccess::All)));
    });
    group.bench_function("status_grant", |b| {
        b.iter(|| rt.block_on(run_list_query(&f, f.grant_status.clone())));
    });
    group.bench_function("identity_grant", |b| {
        b.iter(|| rt.block_on(run_list_query(&f, f.grant_identity.clone())));
    });
    group.finish();

    let admin_url = f.admin_url.clone();
    drop(f);
    rt.block_on(seed::drop_bench_db(&admin_url));
}

criterion_group!(grants_read, benches);
criterion_main!(grants_read);
