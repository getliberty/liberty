//! Phases 2 and 3 of tombstoned-dataset purge: bounded write-path row deletion
//! (`liberty_write.purge_dataset_rows`), defensive name-scoped metadata
//! cleanup, and final `public.datasets` row deletion (`dataset_has_no_rows`).

use sqlx::{PgConnection, Postgres, Transaction};

use super::pass::{PurgeReport, TombstonedDataset};
use crate::error::StoreError;

/// Runs one bounded call to `liberty_write.purge_dataset_rows` and, once zero
/// rows remain across all write-path and history tables, removes any orphaned
/// name-scoped metadata and deletes the tombstoned `public.datasets` row.
pub(super) async fn purge_rows_or_finalize(
    mut tx: Transaction<'_, Postgres>,
    target: &TombstonedDataset,
    limit: i32,
) -> Result<PurgeReport, StoreError> {
    let deleted = sqlx::query_scalar!(
        r#"SELECT liberty_write.purge_dataset_rows($1, $2) AS "deleted!""#,
        target.dataset_id,
        limit,
    )
    .fetch_one(&mut *tx)
    .await?;
    let rows_deleted = u64::try_from(deleted).map_err(|error| StoreError::InvalidStoredValue {
        column: "purge_dataset_rows",
        value: deleted.to_string(),
        reason: error.to_string(),
    })?;
    if rows_deleted > 0 {
        tx.commit().await?;
        return Ok(PurgeReport {
            rows_deleted,
            more_work: true,
            ..PurgeReport::default()
        });
    }
    delete_orphaned_name_scoped_resources(&mut tx, target).await?;
    let removed = sqlx::query!(
        "DELETE FROM public.datasets WHERE dataset_id = $1 AND deleted_at IS NOT NULL",
        target.dataset_id,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let has_more = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM public.datasets WHERE deleted_at IS NOT NULL) AS "has_more!""#,
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(PurgeReport {
        datasets_removed: removed,
        more_work: has_more,
        ..PurgeReport::default()
    })
}

/// Defensive cleanup for tombstones created outside `ManageCatalog::delete_dataset`
/// (which already deletes dataset-scoped `graphql_apis` and `webhooks`
/// atomically while holding the dataset lock): deletes rows only when NO live
/// dataset with the same name exists, never touching wildcard `*` webhooks.
async fn delete_orphaned_name_scoped_resources(
    tx: &mut PgConnection,
    target: &TombstonedDataset,
) -> Result<(), StoreError> {
    sqlx::query!(
        r#"WITH orphaned AS (
             SELECT 1 WHERE NOT EXISTS (
               SELECT 1 FROM public.live_datasets ld
               WHERE ld.project_id = $1 AND ld.name = $2
             )
           ),
           deleted_graphql AS (
             DELETE FROM public.graphql_apis g
             USING orphaned
             WHERE g.project_id = $1 AND g.dataset_name = $2
           )
           DELETE FROM public.webhooks w
           USING orphaned
           WHERE w.project_id = $1
             AND w.dataset_name = $2
             AND w.dataset_name <> '*'"#,
        target.project_id.as_str(),
        target.name.as_str(),
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}
