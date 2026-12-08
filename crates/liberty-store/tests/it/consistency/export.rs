//! A dataset export reads one snapshot (audit `store/export-not-snapshot`):
//! the hosted export is "a point-in-time snapshot" of the dataset as it was
//! when the request was made, so a commit, a tombstone or a purge between
//! two keyset pages never shows up in it. The snapshot's own bounds: it
//! returns its connection when the last page is read, and a stalled reader
//! (`idle_in_transaction_timeout`), a reader below the minimum rate or an
//! export past an operator's maximum lifetime ends with a typed error,
//! never a short export. Human review:
//! transactions and concurrency.

use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

use liberty_core::{HttpLimits, MinDataRate};

use liberty_store::{
    DatasetPurgeOptions, ExportPage, ExportPages, ExportRequest, ExportSnapshotEnd, PurgeReport,
    ReadAccess, StoreError, StoreOptions,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::commit::fixture::Lake;
use crate::fixture;

/// How long a writer may take beside an open export snapshot: a snapshot
/// that blocked writers would hold them until the export ended.
const WRITER_BOUND: Duration = Duration::from_secs(5);

fn one_per_page(min_rate: MinDataRate, max_snapshot: Option<Duration>) -> ExportRequest {
    ExportRequest {
        types: None,
        after_id: None,
        page_size: NonZeroUsize::MIN,
        min_rate,
        max_snapshot,
    }
}

/// A rate floor of `bytes_per_second` after `grace_ms`.
fn rate(bytes_per_second: u64, grace_ms: u64) -> MinDataRate {
    MinDataRate {
        bytes_per_second: NonZeroU64::new(bytes_per_second).unwrap(),
        grace: Duration::from_millis(grace_ms),
    }
}

fn export(lake: &Lake) -> ExportPages {
    lake.store.export_documents(
        &lake.ds,
        |_| ReadAccess::All,
        one_per_page(HttpLimits::DEFAULT.result_rate(), None),
    )
}

/// `(id, body)` of each document of `page`.
fn texts(page: &ExportPage) -> Vec<(String, String)> {
    assert!(page.failure.is_none(), "{:?}", page.failure);
    page.documents
        .iter()
        .map(|doc| (doc.id.to_string(), doc.body.as_json().to_owned()))
        .collect()
}

async fn next(pages: &mut ExportPages) -> Vec<(String, String)> {
    texts(&pages.next_page().await.unwrap().expect("a page"))
}

/// `a` and `b`, written together with `n: 0`.
async fn two_documents(lake: &Lake) {
    lake.commit(
        "t0",
        r#"[{"create":{"_id":"a","_type":"t","n":0}},{"create":{"_id":"b","_type":"t","n":0}}]"#,
    )
    .await
    .unwrap();
}

/// Both readers start with the same public handle. Only the first opens
/// its snapshot before the mode changes.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn export_access_uses_the_first_page_acl(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    two_documents(&lake).await;
    let request = one_per_page(HttpLimits::DEFAULT.result_rate(), None);
    let reader = || {
        lake.store
            .export_documents(&lake.ds, fixture::anonymous, request.clone())
    };
    let (mut active, mut pending) = (reader(), reader());
    assert_eq!(next(&mut active).await[0].0, "a");
    sqlx::query("UPDATE datasets SET acl_mode = 'private' WHERE dataset_id = $1")
        .bind(lake.ds.id)
        .execute(&lake.db)
        .await
        .unwrap();
    assert!(pending.next_page().await.unwrap().is_none());
    assert!(!pending.has_more());
    assert_eq!(next(&mut active).await[0].0, "b");
    assert_eq!(next(&mut export(&lake)).await[0].0, "a");
}

/// A transaction touching `a` and `b` commits between two pages: the
/// export holds both old bodies, and the commit did not wait for it.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn export_pages_see_one_snapshot(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    two_documents(&lake).await;
    let mut pages = export(&lake);
    let first = next(&mut pages).await;
    assert_eq!(first.len(), 1);
    assert!(first[0].1.contains(r#""n":0"#), "{first:?}");

    let both = r#"[{"patch":{"id":"a","set":{"n":1}}},{"patch":{"id":"b","set":{"n":1}}}]"#;
    tokio::time::timeout(WRITER_BOUND, lake.commit("t1", both))
        .await
        .expect("a writer waited for the export snapshot")
        .unwrap();

    let second = next(&mut pages).await;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].0, "b");
    assert!(second[0].1.contains(r#""n":0"#), "torn export: {second:?}");
    assert!(!pages.has_more());
    assert!(pages.next_page().await.unwrap().is_none());
}

/// The dataset is tombstoned and purged after the first page: the export
/// still ends with every document of its snapshot, not a silent short one.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn export_of_a_dataset_purged_between_pages_finishes_from_its_snapshot(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    two_documents(&lake).await;
    let mut pages = export(&lake);
    assert_eq!(next(&mut pages).await[0].0, "a");

    tokio::time::timeout(WRITER_BOUND, async {
        lake.store
            .catalog()
            .delete_dataset(&lake.ds.scope)
            .await
            .unwrap();
        while lake
            .store
            .purge_deleted_datasets_once(DatasetPurgeOptions::default())
            .await
            .unwrap()
            != PurgeReport::default()
        {}
    })
    .await
    .expect("the purge waited for the export snapshot");
    assert!(lake.body("b").await.is_none(), "the purge removed b");

    let second = next(&mut pages).await;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].0, "b");
}

/// The dataset is tombstoned after the export was asked for and before its
/// first page: the snapshot sees no live dataset, a typed not-found.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn export_of_a_dataset_tombstoned_before_its_first_page_is_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    two_documents(&lake).await;
    let mut pages = export(&lake);
    lake.store
        .catalog()
        .delete_dataset(&lake.ds.scope)
        .await
        .unwrap();
    let error = pages.next_page().await.unwrap_err();
    assert!(
        matches!(&error, StoreError::DatasetNotFound(scope) if *scope == lake.ds.scope),
        "{error:?}"
    );
    assert!(!pages.has_more());
}

/// The snapshot holds one pooled connection from its first page to its
/// last, and gives it back as soon as the last page is read, while the
/// caller still holds the reader (a one-connection pool shows both).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn export_returns_its_connection_with_its_last_page(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let one = pool
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(2));
    let lake = Lake::new(one, &connect).await;
    two_documents(&lake).await;
    let mut pages = export(&lake);
    next(&mut pages).await;
    let held = lake.store.dataset(&lake.ds.scope).await.unwrap_err();
    assert!(matches!(held, StoreError::Overloaded(_)), "{held:?}");
    next(&mut pages).await;
    assert!(!pages.has_more());
    lake.store.dataset(&lake.ds.scope).await.unwrap();
}

/// A reader that stalls between pages past `idle_in_transaction_timeout`
/// loses its snapshot: the next page is a typed end (the export reports it),
/// never a page read from a newer state.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_stalled_export_ends_at_the_idle_timeout_with_an_error(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let options = StoreOptions {
        idle_in_transaction_timeout: Duration::from_millis(200),
        ..fixture::OPTIONS
    };
    let lake = Lake::with_options(pool, &connect, &options).await;
    two_documents(&lake).await;
    let mut pages = export(&lake);
    next(&mut pages).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let error = pages.next_page().await.unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::ExportSnapshotEnded(ExportSnapshotEnd::ReaderIdle)
        ),
        "{error:?}"
    );
    assert!(
        !pages.has_more(),
        "an export ends after its snapshot is lost"
    );
}

/// A snapshot lives at most its maximum lifetime: the first page reads,
/// a page asked for later is a typed end, and the export is over.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_export_past_its_snapshot_lifetime_ends_typed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    two_documents(&lake).await;
    let mut pages = lake.store.export_documents(
        &lake.ds,
        |_| ReadAccess::All,
        one_per_page(
            HttpLimits::DEFAULT.result_rate(),
            Some(Duration::from_millis(50)),
        ),
    );
    next(&mut pages).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let error = pages.next_page().await.unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::ExportSnapshotEnded(ExportSnapshotEnd::MaxLifetime)
        ),
        "{error:?}"
    );
    assert!(!pages.has_more());
}

/// The rate floor: past its grace, a reader that took longer than its
/// bytes at the minimum rate allow ends typed; one inside that allowance
/// keeps reading although it is past the grace.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_export_below_its_minimum_rate_ends_typed_and_one_above_it_reads_on(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    two_documents(&lake).await;
    let export = |min_rate| {
        lake.store
            .export_documents(&lake.ds, |_| ReadAccess::All, one_per_page(min_rate, None))
    };
    // A page of one document (tens of bytes) earns no time at 1 MiB/s.
    let mut slow = export(rate(1 << 20, 50));
    // At 1 byte/s it earns seconds: 150 ms is past the grace, inside that.
    let mut fast = export(rate(1, 50));
    next(&mut slow).await;
    next(&mut fast).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let error = slow.next_page().await.unwrap_err();
    assert!(
        matches!(
            error,
            StoreError::ExportSnapshotEnded(ExportSnapshotEnd::TooSlow)
        ),
        "{error:?}"
    );
    assert!(!slow.has_more());
    assert_eq!(next(&mut fast).await.len(), 1);
}
