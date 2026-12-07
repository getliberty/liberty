//! Keyset-paginated HEAD copy (`doc.id > $4`, non-nullable seek starting at
//! `""` so PostgreSQL always uses `documents_pkey`) and atomic in-transaction
//! baseline sequencing + webhook-cursor initialization for dataset forks.

use liberty_core::ProjectId;
use liberty_value::Value;
use sqlx::PgConnection;

use super::super::row::advance_dataset_webhook_cursor;
use super::ForkDataset;
use super::batch::{BatchWrite, InsertBatch, insert_batch};
use crate::error::StoreError;
use crate::log::invalid;
use crate::manage::scope::TenantScope;

/// Bounded number of documents copied per baseline transaction batch on HEAD forks.
const HEAD_FORK_BATCH: i64 = 256;

/// Bounded number of pending baseline transactions stamped per `sequence` call.
const FORK_SEQUENCE_BATCH: i32 = 1_000;

/// Synchronously sequences every baseline transaction written to the brand-new
/// uncommitted `target_id` inside the fork transaction and, when any live
/// project webhook applies (`*` or `target`'s name), advances `webhook_cursors`
/// to the resulting head `seq` before commit so forked documents never trigger
/// a post-fork webhook storm.
pub(super) async fn finalize_fork_log(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    target_id: i32,
) -> Result<(), StoreError> {
    let projects = scope.project_ids();
    let head_seq = sequence_fork_baseline(conn, &projects, project, target_id).await?;
    advance_dataset_webhook_cursor(conn, scope, project, target_id, head_seq).await
}

async fn sequence_fork_baseline(
    conn: &mut PgConnection,
    projects: &[&str],
    project: &ProjectId,
    target_id: i32,
) -> Result<i64, StoreError> {
    loop {
        let row = sqlx::query!(
            r#"SELECT s.hi AS "hi!", s.stamped AS "stamped!"
               FROM public.projects p
               JOIN public.live_datasets d
                 ON d.project_id = p.project_id AND d.dataset_id = $3
               CROSS JOIN LATERAL liberty_write.sequence(d.dataset_id, $4) AS s
               WHERE p.project_id = ANY($1) AND p.project_id = $2"#,
            projects as &[&str],
            project.as_ref(),
            target_id,
            FORK_SEQUENCE_BATCH,
        )
        .fetch_one(&mut *conn)
        .await?;
        if row.stamped < i64::from(FORK_SEQUENCE_BATCH) {
            return Ok(row.hi);
        }
    }
}

/// Streams `source_id`'s live documents in bounded keyset batches into
/// `write.target_id`, rewriting asset `path`/`url` in place and writing
/// baseline `txn_log`/`txn_index`/`txn_pending` rows per batch.
pub(super) async fn copy_head_documents(
    conn: &mut PgConnection,
    write: &BatchWrite<'_>,
    request: &ForkDataset<'_>,
    source_id: i32,
) -> Result<(u64, u64), StoreError> {
    let projects = write.scope.project_ids();
    let mut after = String::new();
    let (mut documents_copied, mut assets_linked) = (0u64, 0u64);
    loop {
        let rows = sqlx::query!(
            r#"SELECT doc.id, doc.body
               FROM public.projects p
               JOIN public.live_datasets s ON s.project_id = p.project_id AND s.dataset_id = $3
               JOIN public.documents doc ON doc.dataset_id = s.dataset_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2
                 AND doc.id > $4
               ORDER BY doc.id ASC
               LIMIT $5"#,
            &projects as &[&str],
            request.project.as_ref(),
            source_id,
            after.as_str(),
            HEAD_FORK_BATCH,
        )
        .fetch_all(&mut *conn)
        .await?;
        let batch_len = rows.len();
        if batch_len == 0 {
            return Ok((documents_copied, assets_linked));
        }
        if let Some(last) = rows.last() {
            after.clone_from(&last.id);
        }
        let mut batch = InsertBatch::new();
        for row in rows {
            let mut doc = Value::from_slice(row.body.as_bytes())
                .map_err(|error| invalid("documents.body", &row.id, error))?;
            if batch.push_for_fork(&row.id, &mut doc, request)? {
                assets_linked += 1;
            }
        }
        documents_copied += u64::try_from(batch.ids.len())
            .map_err(|e| invalid("documents.count", batch.ids.len(), e))?;
        insert_batch(conn, write, batch).await?;
        if i64::try_from(batch_len).is_ok_and(|n| n < HEAD_FORK_BATCH) {
            return Ok((documents_copied, assets_linked));
        }
    }
}
