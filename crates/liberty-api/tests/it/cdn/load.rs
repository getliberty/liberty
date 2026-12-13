//! Render admission and source byte accounting.

use std::num::NonZeroUsize;
use std::sync::Arc;

use liberty_assets::ComputePool;
use liberty_core::Limits;
use liberty_testkit::saturate_compute;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{Cdn, Setup, png};
use crate::data::lake::store;

#[sqlx::test]
async fn a_shed_render_reads_no_blob(pool: PgPoolOptions, connect: PgConnectOptions) {
    let compute = Arc::new(ComputePool::new(&Limits::DEFAULT, NonZeroUsize::MIN).unwrap());
    let setup = Setup {
        pool: Some(Arc::clone(&compute)),
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let permits = saturate_compute(&compute).await.unwrap();
    let full = compute.admitted();
    let response = cdn
        .get(&format!("/images/p1/d1/{}?w=4", image.file), &[])
        .await;
    assert_eq!(response.status, 503);
    assert_eq!(compute.shed(), 2, "the render is shed");
    assert_eq!(cdn.assets.counters().blob_reads, 0, "shed before the read");
    assert_eq!(compute.admitted(), full);
    drop(permits);
    assert_eq!(compute.admitted(), 0);
}

/// A restore left the catalog and object store out of sync. Even valid
/// image bytes must not bypass admission or poison the transform cache.
#[sqlx::test]
async fn render_requires_the_admitted_source_size(pool: PgPoolOptions, connect: PgConnectOptions) {
    let raw = pool.clone().connect_lazy_with(connect.clone());
    // Read each new catalog size immediately. Leave the transform cache enabled.
    let mut setup = Setup::default();
    setup.limits.assets.asset_index_ttl = std::time::Duration::ZERO;
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}?w=4", image.file);
    let size = i64::try_from(image.bytes.len()).unwrap();
    for (stored, status) in [(size - 1, 500), (size + 1, 500), (size, 200)] {
        let changed = sqlx::query("UPDATE asset_blobs SET size = $1")
            .bind(stored)
            .execute(&raw)
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1);
        assert_eq!(cdn.get(&path, &[]).await.status, status);
    }
    assert_eq!(cdn.assets.counters().blob_reads, 3);
}
