//! The single-writer batch call: `liberty_write.commit_batch` with the
//! batch flattened into parallel arrays (`sql/fallback_functions.sql`).

use sqlx::PgPool;

use super::plan::TxnPlan;

/// Commits one A batch: the plans in order, each with its documents.
pub(crate) async fn commit_batch(
    pool: &PgPool,
    ds: i32,
    node: &str,
    epoch: i64,
    plans: &[&TxnPlan],
) -> Result<Vec<(i32, Option<i64>)>, sqlx::Error> {
    let writes: Vec<_> = plans.iter().flat_map(|p| p.writes.iter()).collect();
    let mut first = Vec::with_capacity(plans.len());
    let mut count = Vec::with_capacity(plans.len());
    let mut next = 1_i32;
    for p in plans {
        let n = i32::try_from(p.writes.len()).map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        first.push(next);
        count.push(n);
        next += n;
    }
    sqlx::query_as(
        "SELECT ord, seq FROM liberty_write.commit_batch($1, $2, $3, 'write-path-bench',
            $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
    )
    .bind(ds)
    .bind(node)
    .bind(epoch)
    .bind(plans.iter().map(|p| p.txn.as_str()).collect::<Vec<_>>())
    .bind(plans.iter().map(|p| p.at).collect::<Vec<_>>())
    .bind(
        plans
            .iter()
            .map(|p| p.mutations.as_str())
            .collect::<Vec<_>>(),
    )
    .bind(plans.iter().map(|p| p.effects.as_str()).collect::<Vec<_>>())
    .bind(first)
    .bind(count)
    .bind(writes.iter().map(|_| "u").collect::<Vec<_>>())
    .bind(writes.iter().map(|d| d.id.as_str()).collect::<Vec<_>>())
    .bind(
        writes
            .iter()
            .map(|d| d.expected.as_str())
            .collect::<Vec<_>>(),
    )
    .bind(
        writes
            .iter()
            .map(|d| d.doc_type.as_str())
            .collect::<Vec<_>>(),
    )
    .bind(writes.iter().map(|d| d.body.as_str()).collect::<Vec<_>>())
    .bind(
        writes
            .iter()
            .map(|d| d.shadow.as_deref())
            .collect::<Vec<_>>(),
    )
    .fetch_all(pool)
    .await
}
