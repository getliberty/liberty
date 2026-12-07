//! Tenant-scoped mirror status, confirmation lock, and promotion queries on
//! [`ManageCatalog`]. Every statement filters on `p.project_id = ANY($1)` and
//! reads `live_datasets`.
//! Human review: tenant scope, lock order (`live_datasets FOR SHARE` ->
//! `Dataset` exclusive -> `Sequencer` exclusive), webhook cursor cutover, and
//! mirror-incarnation confirmation binding.

use std::collections::HashMap;

use liberty_core::{DatasetName, DatasetScope, ProjectId};
use sqlx::PgConnection;

use super::row::{advance_dataset_webhook_cursor, lock_live_dataset_share};
use crate::catalog::decode;
use crate::error::StoreError;
use crate::locks::{self, LockClass, LockMode};
use crate::manage::{ManageCatalog, TenantScope};
use crate::mirror::{
    MirrorPromoteOutcome, MirrorStateRow, MirrorStatus, RawMirrorRow, decode_row,
    sequence_mirror_log,
};

impl ManageCatalog {
    /// Returns the mirror state of `dataset` in `scope`, or `None` if it is a
    /// normal writable dataset. Fails with `DatasetNotFound` / `ProjectNotFound`
    /// when missing or outside `scope`.
    pub async fn mirror_state(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
    ) -> Result<Option<MirrorStateRow>, StoreError> {
        scope
            .project(&dataset.project)
            .ok_or(StoreError::ProjectNotFound)?;
        let row = sqlx::query!(
            r#"SELECT d.dataset_id AS "dataset_id!",
                      m.dataset_id AS "mirror_dataset_id?",
                      m.source_url AS "source_url?",
                      m.source_dataset AS "source_dataset?",
                      m.api_version AS "api_version?",
                      m.state AS "state?",
                      m.last_event_id,
                      m.last_transaction_id,
                      m.documents_synced AS "documents_synced?",
                      m.transactions_synced AS "transactions_synced?",
                      m.assets_synced AS "assets_synced?",
                      m.last_synced_at,
                      m.last_error,
                      m.created_at AS "created_at?",
                      m.updated_at AS "updated_at?"
               FROM public.projects p
               JOIN public.live_datasets d ON d.project_id = p.project_id AND d.name = $3
               LEFT JOIN public.mirror_state m ON m.dataset_id = d.dataset_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2"#,
            &scope.project_ids() as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| StoreError::DatasetNotFound(dataset.clone()))?;
        let Some(mirror_id) = row.mirror_dataset_id else {
            return Ok(None);
        };
        let raw = RawMirrorRow {
            dataset_id: mirror_id,
            source_url: required("mirror_state.source_url", row.source_url)?,
            source_dataset: required("mirror_state.source_dataset", row.source_dataset)?,
            api_version: required("mirror_state.api_version", row.api_version)?,
            state: required("mirror_state.state", row.state)?,
            last_event_id: row.last_event_id,
            last_transaction_id: row.last_transaction_id,
            documents_synced: required("mirror_state.documents_synced", row.documents_synced)?,
            transactions_synced: required(
                "mirror_state.transactions_synced",
                row.transactions_synced,
            )?,
            assets_synced: required("mirror_state.assets_synced", row.assets_synced)?,
            last_synced_at: row.last_synced_at,
            last_error: row.last_error,
            created_at: required("mirror_state.created_at", row.created_at)?,
            updated_at: required("mirror_state.updated_at", row.updated_at)?,
        };
        Ok(Some(decode_row(raw)?))
    }

    /// Returns active mirror states keyed by dataset name for all live mirrored
    /// datasets in `project`.
    pub async fn mirror_states_in_project(
        conn: &mut PgConnection,
        scope: &TenantScope,
        project: &ProjectId,
    ) -> Result<HashMap<DatasetName, MirrorStateRow>, StoreError> {
        scope.project(project).ok_or(StoreError::ProjectNotFound)?;
        let rows = sqlx::query!(
            r#"SELECT d.name AS "dataset_name!",
                      m.dataset_id, m.source_url, m.source_dataset, m.api_version, m.state,
                      m.last_event_id, m.last_transaction_id, m.documents_synced,
                      m.transactions_synced, m.assets_synced, m.last_synced_at, m.last_error,
                      m.created_at, m.updated_at
               FROM public.projects p
               JOIN public.live_datasets d ON d.project_id = p.project_id
               JOIN public.mirror_state m ON m.dataset_id = d.dataset_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2"#,
            &scope.project_ids() as &[&str],
            project.as_ref(),
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let name: DatasetName = decode("datasets.name", row.dataset_name)?;
            let state = decode_row(RawMirrorRow {
                dataset_id: row.dataset_id,
                source_url: row.source_url,
                source_dataset: row.source_dataset,
                api_version: row.api_version,
                state: row.state,
                last_event_id: row.last_event_id,
                last_transaction_id: row.last_transaction_id,
                documents_synced: row.documents_synced,
                transactions_synced: row.transactions_synced,
                assets_synced: row.assets_synced,
                last_synced_at: row.last_synced_at,
                last_error: row.last_error,
                created_at: row.created_at,
                updated_at: row.updated_at,
            })?;
            out.insert(name, state);
        }
        Ok(out)
    }

    /// Locks the live dataset (Tier 0 `FOR SHARE` -> Tier 1 `Dataset` exclusive)
    /// and returns `mirror_state.created_at` in Unix microseconds so destructive
    /// promotion confirmations bind to the active mirror incarnation (rejecting
    /// confirmations opened before a `--rebaseline`). Returns `Ok(None)` when
    /// `dataset` is live but not mirrored.
    pub async fn lock_mirror(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
    ) -> Result<Option<i64>, StoreError> {
        let ds_id = lock_live_dataset_for_mirror(conn, scope, dataset).await?;
        locks::take(conn, LockClass::Dataset, ds_id, LockMode::Exclusive).await?;
        let row = Self::mirror_state(conn, scope, dataset).await?;
        Ok(row.map(|r| r.created_at.micros()))
    }

    /// Explicitly promotes a mirrored dataset to a normal writable dataset
    /// under Tier 0 (`live_datasets FOR SHARE`) -> Tier 1 (`Dataset` exclusive)
    /// -> Tier 2 (`Sequencer` exclusive) -> Tier 5 (`mirror_state FOR UPDATE`):
    /// 1. Locks `public.mirror_state FOR UPDATE OF m` and refuses promotion
    ///    when `state` is `Failed` or `Bootstrapping` unless `force` is true.
    /// 2. Synchronously sequences all pending mirrored transactions so the head
    ///    `seq` is exact.
    /// 3. Advances `public.webhook_cursors` to the dataset's head `seq` when
    ///    any live webhook applies, preventing a post-promote webhook storm.
    /// 4. Deletes `public.mirror_state`, unlocking normal writes.
    pub async fn promote_mirror(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
        force: bool,
    ) -> Result<MirrorPromoteOutcome, StoreError> {
        let ds_id = lock_live_dataset_for_mirror(conn, scope, dataset).await?;
        locks::take(conn, LockClass::Dataset, ds_id, LockMode::Exclusive).await?;
        locks::take(conn, LockClass::Sequencer, ds_id, LockMode::Exclusive).await?;
        if !lock_mirror_row_for_promote(conn, scope, dataset).await? {
            return Ok(MirrorPromoteOutcome::NotMirrored);
        }
        let Some(current) = Self::mirror_state(conn, scope, dataset).await? else {
            return Ok(MirrorPromoteOutcome::NotMirrored);
        };
        if matches!(
            current.state,
            MirrorStatus::Failed | MirrorStatus::Bootstrapping
        ) && !force
        {
            return Ok(MirrorPromoteOutcome::FailedRequiresForce(current));
        }
        let head_seq = sequence_mirror_log(conn, ds_id).await?;
        advance_dataset_webhook_cursor(conn, scope, &dataset.project, ds_id, head_seq).await?;
        sqlx::query!(
            "DELETE FROM public.mirror_state m
             USING public.live_datasets d, public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND d.project_id = p.project_id AND d.name = $3
               AND m.dataset_id = d.dataset_id",
            &scope.project_ids() as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
        )
        .execute(&mut *conn)
        .await?;
        Ok(MirrorPromoteOutcome::Promoted(current))
    }
}

async fn lock_mirror_row_for_promote(
    conn: &mut PgConnection,
    scope: &TenantScope,
    dataset: &DatasetScope,
) -> Result<bool, StoreError> {
    let locked = sqlx::query_scalar!(
        "SELECT m.dataset_id
         FROM public.projects p
         JOIN public.live_datasets d ON d.project_id = p.project_id AND d.name = $3
         JOIN public.mirror_state m ON m.dataset_id = d.dataset_id
         WHERE p.project_id = ANY($1) AND p.project_id = $2
         FOR UPDATE OF m",
        &scope.project_ids() as &[&str],
        dataset.project.as_ref(),
        dataset.dataset.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(locked.is_some())
}

async fn lock_live_dataset_for_mirror(
    conn: &mut PgConnection,
    scope: &TenantScope,
    dataset: &DatasetScope,
) -> Result<i32, StoreError> {
    let row = lock_live_dataset_share(conn, scope, &dataset.project, &dataset.dataset)
        .await?
        .ok_or_else(|| StoreError::DatasetNotFound(dataset.clone()))?;
    Ok(row.dataset_id)
}

fn required<T>(column: &'static str, value: Option<T>) -> Result<T, StoreError> {
    value.ok_or_else(|| StoreError::InvalidStoredValue {
        column,
        value: "NULL".to_owned(),
        reason: "missing mirror_state column on joined row".to_owned(),
    })
}
