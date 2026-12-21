//! Multi-node due release claiming via `FOR UPDATE OF rs SKIP LOCKED`
//! (`claim_due.sql`, migration `0010_release_schedules.sql`, M5 Task R2).

use std::time::Duration;

use crate::write::CommitPool;
use liberty_core::{AclMode, DatasetName, DatasetScope, ProjectId, ReleaseId, Rev, Timestamp};

use crate::catalog::DatasetHandle;
use crate::error::StoreError;

/// One due scheduled-release job claimed via `FOR UPDATE SKIP LOCKED`.
#[derive(Debug, Clone)]
pub(super) struct ClaimedSchedule {
    pub(super) dataset: DatasetHandle,
    pub(super) release_id: ReleaseId,
    pub(super) scheduled_by: String,
    pub(super) release_rev: Rev,
    pub(super) attempts: u32,
}

struct ClaimRow {
    dataset_id: i32,
    project_id: String,
    dataset_name: String,
    acl_mode: String,
    release_id: String,
    scheduled_by: String,
    release_rev: String,
    attempts: i32,
}

/// Claims up to `limit` due, unclaimed (or expired-lease) release schedule rows
/// using `FOR UPDATE OF rs SKIP LOCKED`. A row that does not decode is logged
/// and left to its lease: it never holds up the rest of the batch.
pub(super) async fn claim_due(
    pool: &CommitPool,
    now: Timestamp,
    claim_ttl: Duration,
    limit: u32,
) -> Result<Vec<ClaimedSchedule>, StoreError> {
    let now_dt = now.to_offset_date_time();
    let ttl = time::Duration::try_from(claim_ttl).map_err(|error| {
        tracing::error!(%error, "claim_ttl exceeds time::Duration range");
        StoreError::Invariant("claim_ttl exceeds time::Duration range")
    })?;
    let claimed_until = now_dt + ttl;
    let limit_i64 = i64::from(limit);

    let rows = pool
        .run(async |conn| {
            sqlx::query_file!(
                "src/release/claim_due.sql",
                now_dt,
                claimed_until,
                limit_i64,
            )
            .fetch_all(&mut *conn)
            .await
        })
        .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let schedule = decode_claimed_schedule(ClaimRow {
            dataset_id: row.dataset_id,
            project_id: row.project_id,
            dataset_name: row.dataset_name,
            acl_mode: row.acl_mode,
            release_id: row.release_id,
            scheduled_by: row.scheduled_by,
            release_rev: row.release_rev,
            attempts: row.attempts,
        });
        match schedule {
            Ok(schedule) => out.push(schedule),
            Err(error) => tracing::error!(%error, "a due release schedule could not be read"),
        }
    }
    Ok(out)
}

fn decode_claimed_schedule(row: ClaimRow) -> Result<ClaimedSchedule, StoreError> {
    let invalid = |column, value: &str, reason: String| StoreError::InvalidStoredValue {
        column,
        value: value.to_owned(),
        reason,
    };
    let scope = DatasetScope {
        project: row
            .project_id
            .parse::<ProjectId>()
            .map_err(|e| invalid("datasets.project_id", &row.project_id, e.to_string()))?,
        dataset: row
            .dataset_name
            .parse::<DatasetName>()
            .map_err(|e| invalid("datasets.name", &row.dataset_name, e.to_string()))?,
    };
    let acl_mode = row
        .acl_mode
        .parse::<AclMode>()
        .map_err(|e| invalid("datasets.acl_mode", &row.acl_mode, e.to_string()))?;
    let release_id = row.release_id.parse::<ReleaseId>().map_err(|e| {
        invalid(
            "release_schedules.release_id",
            &row.release_id,
            e.to_string(),
        )
    })?;
    let release_rev = row.release_rev.parse::<Rev>().map_err(|e| {
        invalid(
            "release_schedules.release_rev",
            &row.release_rev,
            e.to_string(),
        )
    })?;
    let attempts = u32::try_from(row.attempts).map_err(|e| {
        invalid(
            "release_schedules.attempts",
            &row.attempts.to_string(),
            e.to_string(),
        )
    })?;
    Ok(ClaimedSchedule {
        dataset: DatasetHandle {
            id: row.dataset_id,
            scope,
            acl_mode,
        },
        release_id,
        scheduled_by: row.scheduled_by,
        release_rev,
        attempts,
    })
}

/// Gives back the attempt a claim of `job` spent, when it ended for a reason
/// that is not the release's own (the store failed, the dataset refuses
/// commits). The lease stays, so the retry waits for it to expire instead of
/// taking a place in every batch until then.
pub(super) async fn refund_attempt(
    pool: &CommitPool,
    job: &ClaimedSchedule,
) -> Result<(), StoreError> {
    let mut conn = pool.acquire().await?;
    sqlx::query!(
        "UPDATE public.release_schedules
            SET attempts = GREATEST(attempts - 1, 0)
          WHERE dataset_id = $1 AND release_id = $2 AND release_rev = $3",
        job.dataset.id,
        job.release_id.as_str(),
        job.release_rev.as_str(),
    )
    .execute(&mut *conn)
    .await?;
    conn.keep();
    Ok(())
}
