//! `public.release_schedules` atomic commit-transaction mutations
//! (migration `0010_release_schedules.sql`, M5 Task R2).

use liberty_core::{ReleaseId, Rev, Timestamp};
use sqlx::PgConnection;

use crate::error::StoreError;
use crate::write::{Author, CommitPool};

/// A `public.release_schedules` mutation committed atomically inside the same
/// PostgreSQL transaction as `liberty_write.commit_txn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScheduleOp {
    /// Insert or replace the release's schedule row (resetting `claimed_until`
    /// and `attempts`).
    Upsert {
        release_id: ReleaseId,
        publish_at: Timestamp,
        release_rev: Rev,
    },
    /// Delete any schedule row for `release_id` (on unschedule or publish).
    Delete { release_id: ReleaseId },
    /// Atomically park a terminally failed schedule row inside the same
    /// Postgres transaction that writes `error.message` onto `_.releases.<id>`:
    /// advances `release_rev` to `new_rev`, raises `attempts` to at least
    /// `min_attempts`, and sets `claimed_until = 'infinity'` so `claim_due`
    /// skips the row while scheduled-release locks remain active.
    Park {
        release_id: ReleaseId,
        expected_rev: Rev,
        new_rev: Rev,
        min_attempts: i32,
    },
}

impl ScheduleOp {
    /// Whether this op inserts or replaces a schedule row (requiring the
    /// Tier 2b exclusive schedule lock so concurrent published deletes
    /// serialise with `release.schedule`).
    pub(crate) fn is_upsert(&self) -> bool {
        matches!(self, Self::Upsert { .. })
    }
}

/// Applies every [`ScheduleOp`] inside the open commit transaction `tx` so
/// `public.release_schedules` always commits or rolls back with `commit_txn`.
pub(crate) async fn apply_schedule_ops(
    tx: &mut PgConnection,
    ds: i32,
    author: &Author,
    ops: &[ScheduleOp],
) -> Result<(), sqlx::Error> {
    for op in ops {
        match op {
            ScheduleOp::Upsert {
                release_id,
                publish_at,
                release_rev,
            } => {
                upsert_schedule(
                    &mut *tx,
                    ds,
                    release_id,
                    *publish_at,
                    author.as_str(),
                    release_rev,
                )
                .await?;
            }
            ScheduleOp::Delete { release_id } => {
                delete_schedule(&mut *tx, ds, release_id).await?;
            }
            ScheduleOp::Park {
                release_id,
                expected_rev,
                new_rev,
                min_attempts,
            } => {
                park_schedule_in_tx(
                    &mut *tx,
                    ds,
                    release_id,
                    expected_rev,
                    new_rev,
                    *min_attempts,
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// Upserts one schedule row inside an active commit transaction.
async fn upsert_schedule(
    tx: &mut PgConnection,
    ds: i32,
    release_id: &ReleaseId,
    publish_at: Timestamp,
    scheduled_by: &str,
    release_rev: &Rev,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO public.release_schedules
            (dataset_id, release_id, publish_at, scheduled_by, release_rev, claimed_until, attempts)
         VALUES ($1, $2, $3, $4, $5, NULL, 0)
         ON CONFLICT (dataset_id, release_id) DO UPDATE
            SET publish_at = EXCLUDED.publish_at,
                scheduled_by = EXCLUDED.scheduled_by,
                release_rev = EXCLUDED.release_rev,
                claimed_until = NULL,
                attempts = 0",
        ds,
        release_id.as_str(),
        publish_at.to_offset_date_time(),
        scheduled_by,
        release_rev.as_str(),
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Deletes a release's schedule row inside an active commit transaction.
async fn delete_schedule(
    tx: &mut PgConnection,
    ds: i32,
    release_id: &ReleaseId,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM public.release_schedules
          WHERE dataset_id = $1 AND release_id = $2",
        ds,
        release_id.as_str(),
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Atomically parks a terminally failed schedule row inside the same commit
/// transaction that records `error.message` on `_.releases.<id>`.
async fn park_schedule_in_tx(
    tx: &mut PgConnection,
    ds: i32,
    release_id: &ReleaseId,
    expected_rev: &Rev,
    new_rev: &Rev,
    min_attempts: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE public.release_schedules
            SET release_rev = $4,
                attempts = GREATEST(attempts, $5),
                claimed_until = 'infinity'::timestamptz
          WHERE dataset_id = $1
            AND release_id = $2
            AND release_rev = $3",
        ds,
        release_id.as_str(),
        expected_rev.as_str(),
        new_rev.as_str(),
        min_attempts,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Removes a stale schedule row only if `release_rev` still matches, so a
/// newly re-scheduled release is never accidentally deleted.
pub(crate) async fn delete_schedule_if_rev(
    pool: &CommitPool,
    ds: i32,
    release_id: &ReleaseId,
    release_rev: &Rev,
) -> Result<(), StoreError> {
    let mut conn = pool.acquire().await?;
    sqlx::query!(
        "DELETE FROM public.release_schedules
          WHERE dataset_id = $1 AND release_id = $2 AND release_rev = $3",
        ds,
        release_id.as_str(),
        release_rev.as_str(),
    )
    .execute(&mut *conn)
    .await?;
    conn.keep();
    Ok(())
}

pub(super) fn attempts_i32(value: u32) -> Result<i32, StoreError> {
    i32::try_from(value).map_err(|error| {
        tracing::error!(%error, value, "max_attempts exceeds i32::MAX");
        StoreError::Invariant("max_attempts exceeds i32::MAX")
    })
}
