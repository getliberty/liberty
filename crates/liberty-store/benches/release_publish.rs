//! Content release publish benchmark (**RB1**, M5 Task R2):
//! publish a release of 1,000 versions in one atomic `Store::commit`
//! (budget: ≤ 1 s, listener events for all 1,000 versions in one transaction).
//!
//! Requires `DATABASE_URL` (`eval "$(cargo xtask testdb env)"`).

use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use liberty_core::{AclMode, DatasetScope, EvaluationMemory, Limits, ReleaseId, api_version};
use liberty_mutate::{ArrayKeys, ReleaseAction};
use liberty_store::{
    Author, CommitBody, CommitMode, CommitOutcome, CommitRequest, DatabaseUrl, DatasetHandle,
    DocumentBody, NewProject, PushdownMode, ReleaseBatch, Store, StoreConfig, StoreOptions,
};
use liberty_value::Value;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection as _, PgConnection, PgPool};

const VERSION_COUNT: usize = 1_000;
const EXISTING_PUBLISHED: usize = 500;

struct BenchEnv {
    store: Store,
    pool: PgPool,
    ds: DatasetHandle,
    next_id: AtomicU64,
}

async fn recreate_bench_db(admin_url: &str) -> String {
    let base: PgConnectOptions = admin_url.parse().expect("valid DATABASE_URL");
    let mut admin = PgConnection::connect_with(&base)
        .await
        .expect("connect admin");
    sqlx::query("DROP DATABASE IF EXISTS liberty_bench_release WITH (FORCE)")
        .execute(&mut admin)
        .await
        .expect("drop bench db");
    sqlx::query("CREATE DATABASE liberty_bench_release")
        .execute(&mut admin)
        .await
        .expect("create bench db");
    admin.close().await.expect("close admin");
    let (prefix, _) = admin_url.rsplit_once('/').expect("DATABASE_URL has /db");
    format!("{prefix}/liberty_bench_release")
}

async fn setup() -> BenchEnv {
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
    let scope = DatasetScope {
        project: "benchproj".parse().expect("project"),
        dataset: "rb1".parse().expect("dataset"),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "u1")
        .await
        .expect("create dataset");
    let ds = store.dataset(&scope).await.expect("resolve dataset");
    BenchEnv {
        store,
        pool,
        ds,
        next_id: AtomicU64::new(1),
    }
}

fn realistic_post(id: &str, rev: &str, tag: &str, idx: usize) -> DocumentBody {
    let json = format!(
        r#"{{"_id":"{id}","_type":"post","_rev":"{rev}","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z","title":"Release article {tag} #{idx}","slug":{{"_type":"slug","current":"article-{tag}-{idx}"}},"author":{{"_type":"reference","_ref":"author-{author}"}},"tags":["release","content","bench-{bucket}"],"body":[{{"_type":"block","_key":"b1","style":"normal","children":[{{"_type":"span","_key":"s1","text":"Portable Text paragraph for article {idx} in {tag} with structured editorial copy and realistic JSON payload size."}}],"markDefs":[]}}]}}"#,
        author = idx % 20,
        bucket = idx % 10,
    );
    DocumentBody::from_json(json).expect("valid synthetic post")
}

async fn seed_release(env: &BenchEnv, tag: &str) -> ReleaseId {
    let rel_str = format!("rel-{tag}");
    let release: ReleaseId = rel_str.parse().expect("valid release id");
    let release_doc = DocumentBody::from_json(format!(
        r#"{{"_id":"_.releases.{rel_str}","_type":"system.release","_rev":"seed-{tag}","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z","name":"{rel_str}","state":"active","metadata":{{"title":"RB1 {tag}","releaseType":"asap"}}}}"#
    ))
    .expect("valid release doc");

    let mut docs = Vec::with_capacity(1 + EXISTING_PUBLISHED + VERSION_COUNT);
    docs.push(Ok::<_, liberty_store::StoreError>(release_doc));
    for i in 0..EXISTING_PUBLISHED {
        docs.push(Ok(realistic_post(
            &format!("{tag}-doc-{i:04}"),
            &format!("seed-pub-{tag}-{i}"),
            "before",
            i,
        )));
    }
    for i in 0..VERSION_COUNT {
        docs.push(Ok(realistic_post(
            &format!("versions.{rel_str}.{tag}-doc-{i:04}"),
            &format!("seed-ver-{tag}-{i}"),
            tag,
            i,
        )));
    }
    env.store
        .import(&env.ds, docs, "u1")
        .await
        .expect("seed release docs");
    release
}

async fn publish_release(env: &BenchEnv, release: &ReleaseId, txn: &str) -> CommitOutcome {
    let req = CommitRequest {
        txn: txn.parse().expect("txn id"),
        author: Author::new("u1"),
        body: CommitBody::Release(ReleaseBatch::new(vec![ReleaseAction::Publish {
            release: release.clone(),
            if_revision: None,
        }])),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: api_version!(2025, 2, 19),
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: liberty_store::WriteGrants::allow_all(),
        selection_access: liberty_store::ReadAccess::All,
    };
    env.store
        .commit(&env.ds, req)
        .await
        .expect("publish release")
}

async fn wait_sequenced(env: &BenchEnv) {
    let start = Instant::now();
    loop {
        let pending: i64 =
            sqlx::query_scalar("SELECT count(*) FROM public.txn_pending WHERE dataset_id = $1")
                .bind(env.ds.id)
                .fetch_one(&env.pool)
                .await
                .expect("count pending");
        if pending == 0 {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "sequencer did not drain {pending} pending transactions"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

async fn verify_parity_and_report(env: &BenchEnv) {
    let rel = seed_release(env, "parity").await;
    // `store.import` does not spawn a sequencer task; stamp the seed txn first.
    sqlx::query("SELECT liberty_write.sequence($1, 5000)")
        .bind(env.ds.id)
        .execute(&env.pool)
        .await
        .expect("sequence seed");
    let before_seq = env.store.log_head(&env.ds).await.expect("log head");

    let commit_start = Instant::now();
    let outcome = publish_release(env, &rel, "t-rb1-parity").await;
    let commit_ms = commit_start.elapsed().as_secs_f64() * 1e3;
    assert!(matches!(outcome, CommitOutcome::Committed(_)));

    let seq_start = Instant::now();
    wait_sequenced(env).await;
    let seq_ms = seq_start.elapsed().as_secs_f64() * 1e3;

    let events = assert_parity_state(env, &rel, before_seq).await;
    writeln!(
        std::io::stderr(),
        "RB1 parity ok: 1,000 versions published in 1 txn ({events} doc events); commit={commit_ms:.2} ms, sequence={seq_ms:.2} ms",
    )
    .expect("write parity line to stderr");
}

async fn assert_parity_state(
    env: &BenchEnv,
    rel: &ReleaseId,
    before_seq: liberty_store::Seq,
) -> usize {
    let published: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.documents WHERE dataset_id = $1 AND id LIKE 'parity-doc-%'",
    )
    .bind(env.ds.id)
    .fetch_one(&env.pool)
    .await
    .expect("count published");
    let remaining_versions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.documents WHERE dataset_id = $1 AND variant = $2",
    )
    .bind(env.ds.id)
    .bind(rel.as_str())
    .fetch_one(&env.pool)
    .await
    .expect("count remaining versions");
    assert_eq!(
        published,
        i64::try_from(VERSION_COUNT).expect("version count fits i64")
    );
    assert_eq!(remaining_versions, 0);

    let rel_body: String =
        sqlx::query_scalar("SELECT body FROM public.documents WHERE dataset_id = $1 AND id = $2")
            .bind(env.ds.id)
            .bind(format!("_.releases.{rel}"))
            .fetch_one(&env.pool)
            .await
            .expect("release doc");
    let rel_val = Value::from_slice(rel_body.as_bytes()).expect("parse release doc");
    assert_eq!(
        rel_val.get("state").and_then(Value::as_str),
        Some("published")
    );
    assert_eq!(
        rel_val
            .get("finalDocumentStates")
            .and_then(Value::as_array)
            .expect("finalDocumentStates array")
            .len(),
        VERSION_COUNT
    );

    let entries = env
        .store
        .log_since(&env.ds, before_seq, 10)
        .await
        .expect("log_since");
    assert_eq!(entries.len(), 1, "RB1 must emit exactly 1 transaction");
    assert_eq!(entries[0].documents.len(), VERSION_COUNT * 2 + 1);
    entries[0].documents.len()
}

fn rb1_benchmark(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let env = rt.block_on(setup());
    rt.block_on(verify_parity_and_report(&env));

    let mut group = c.benchmark_group("rb1_release_publish");
    group.sample_size(10);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(6));
    let env_ref = &env;
    group.bench_function("publish_1000_versions", |b| {
        b.to_async(&rt).iter_batched(
            || {
                let n = env_ref.next_id.fetch_add(1, Ordering::Relaxed);
                let tag = format!("b{n}");
                let rel = tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(seed_release(env_ref, &tag))
                });
                (rel, format!("t-rb1-{n}"))
            },
            |(rel, txn)| async move {
                let outcome = publish_release(env_ref, &rel, &txn).await;
                assert!(matches!(outcome, CommitOutcome::Committed(_)));
            },
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

criterion_group!(benches, rb1_benchmark);
criterion_main!(benches);
