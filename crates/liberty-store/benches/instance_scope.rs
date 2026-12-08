//! Scope resolution for an instance-only call. Requires a local test
//! `DATABASE_URL`. The directory uses temporary tables on one transaction.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_store::{ManageCatalog, ScopeGrants, Store, StoreOptions};
use sqlx::{Executor, PgPool};
use tokio::runtime::Builder;

fn instance_scope(c: &mut Criterion) {
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let _guard = runtime.enter();
    let pool = PgPool::connect_lazy(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    let store = Store::from_pool(pool, StoreOptions::TEST).unwrap();
    let catalog = store.manage();
    let issuer = catalog.scope_issuer().unwrap();
    let grants = ScopeGrants::instance();
    let mut tx = runtime.block_on(catalog.begin()).unwrap();
    runtime
        .block_on(tx.execute(
            "CREATE TEMP TABLE organizations ON COMMIT DROP AS
             SELECT 'org'||i AS organization_id FROM generate_series(1,1000)i;
             CREATE TEMP TABLE projects ON COMMIT DROP AS
             SELECT 'p'||i AS project_id, 'org'||((i%1000)+1) AS organization_id
             FROM generate_series(1,100000)i",
        ))
        .unwrap();

    let mut full = || {
        runtime
            .block_on(ManageCatalog::resolve_scope(&issuer, &mut tx, &grants))
            .unwrap()
    };
    let narrow = || ManageCatalog::instance_scope(&issuer, black_box(&grants));
    let directory = full();
    assert_eq!(directory.projects().len(), 100_000);
    assert_eq!(directory.organizations().len(), 1_000);
    assert_eq!(directory.is_instance(), narrow().is_instance());
    drop(directory);
    let mut group = c.benchmark_group("instance_scope");
    group.bench_function("with_directory", |b| b.iter(&mut full));
    group.bench_function("standing_only", |b| b.iter(narrow));
    group.finish();
    runtime.block_on(tx.rollback()).unwrap();
}

criterion_group!(benches, instance_scope);
criterion_main!(benches);
