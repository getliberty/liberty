//! Shared setup for the durable-read watermark tests.

use sqlx::PgPool;
use uuid::Uuid;

use crate::commit::fixture::Lake;

/// Installs a live lease for a nonexistent node so background sequencers
/// defer and the test controls every `sequence` / `sequence_led` call.
pub(super) async fn pause_sequencer(db: &PgPool, ds: i32) -> Uuid {
    let holder = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO public.sequencer_lease (dataset_id, node, expires_at)
         VALUES ($1, $2, clock_timestamp() + interval '5 minutes')
         ON CONFLICT (dataset_id) DO UPDATE
           SET node = EXCLUDED.node, expires_at = EXCLUDED.expires_at",
    )
    .bind(ds)
    .bind(holder)
    .execute(db)
    .await
    .unwrap();
    holder
}

/// Commits `mutations` as `txn_id` and stamps it asynchronously as `holder`.
pub(super) async fn commit_and_stamp_async(
    lake: &Lake,
    holder: Uuid,
    txn_id: &str,
    mutations: &str,
) -> (Option<i64>, i64) {
    lake.commit(txn_id, mutations).await.unwrap();
    let (hi, stamped, _): (Option<i64>, i64, String) = sqlx::query_as(
        "SELECT hi, stamped, lease FROM liberty_write.sequence_led($1, 10, $2, 300, false)",
    )
    .bind(lake.ds.id)
    .bind(holder)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    (hi, stamped)
}
