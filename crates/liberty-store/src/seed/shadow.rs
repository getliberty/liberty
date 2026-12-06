//! Private offline rehearsal state. One primary-key lookup per replayed
//! document and one statement per bounded snapshot batch. The caller owns
//! validation, replay order and conflict policy. No dataset is involved.
//!
//! Runtime statements (decision `2026-12-12-sql-structure-rules`, rule 2):
//! the temporary relation exists only in this transaction. Static SQL with
//! bound values, never prepared across rehearsals.

use liberty_core::{DocumentId, TransactionId};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use super::encode::batch::duplicate;
use crate::log::invalid;
use crate::sqlstate::{is_duplicate_json_key, is_unique_violation};
use crate::{Store, StoreError};

/// Keep the replay path exact. Import snapshots arrive as raw text so
/// duplicate keys and decimal digits survive until PostgreSQL checks them.
enum Batch<'a> {
    Exact(&'a [Value]),
    Content(&'a [String]),
}

// Two static input projections, one insert and one indexed match statement.
// Materialize the import projection once per row even though both the id
// and body are read. Only the top-level revision is removed.
macro_rules! batch_query {
    ($batch:expr, $statement:literal) => {
        match $batch {
            Batch::Exact(rows) => (
                sqlx::query(concat!(
                    "WITH batch(body) AS (SELECT * FROM unnest($1::jsonb[])) ",
                    $statement
                ))
                .bind(rows),
                rows.len(),
            ),
            Batch::Content(rows) => (
                sqlx::query(concat!(
                    "WITH batch(body) AS MATERIALIZED (
                         SELECT JSON(raw WITH UNIQUE KEYS)::jsonb - '_rev'
                         FROM unnest($1::text[]) AS docs(raw)
                     ) ",
                    $statement
                ))
                .bind(rows),
                rows.len(),
            ),
        }
    };
}

fn batch_error(error: sqlx::Error) -> StoreError {
    if is_unique_violation(&error) {
        duplicate("(shadow snapshot)")
    } else if is_duplicate_json_key(&error) {
        StoreError::InvalidDocument {
            id: "(snapshot batch)".to_owned(),
            reason: "duplicate JSON key".to_owned(),
        }
    } else {
        StoreError::from(error)
    }
}

/// A connection-local snapshot. Dropping it early rolls back the transaction.
/// Load the initial documents, replay changes, then compare the final snapshot.
#[derive(Debug)]
pub struct ShadowRehearsal {
    tx: Transaction<'static, Postgres>,
}

impl Store {
    /// Start an empty rehearsal. Holds one pooled connection until rollback.
    pub async fn shadow_rehearsal(&self) -> Result<ShadowRehearsal, StoreError> {
        ShadowRehearsal::start(self.pool.begin_owned().await?).await
    }
}

impl ShadowRehearsal {
    async fn start(mut tx: Transaction<'static, Postgres>) -> Result<Self, StoreError> {
        sqlx::query(
            r#"CREATE TEMP TABLE shadow_snapshot (
                id text COLLATE "C" PRIMARY KEY,
                body jsonb NOT NULL,
                matched boolean NOT NULL DEFAULT false,
                CHECK (id IS NOT DISTINCT FROM body->>'_id')
            ) ON COMMIT DROP"#,
        )
        .persistent(false)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "CREATE TEMP TABLE shadow_claims (
                is_cursor boolean NOT NULL,
                digest bytea NOT NULL,
                PRIMARY KEY (is_cursor, digest)
            ) ON COMMIT DROP",
        )
        .persistent(false)
        .execute(&mut *tx)
        .await?;
        Ok(Self { tx })
    }

    /// Insert one validated batch. Duplicate ids abort the rehearsal without
    /// exposing PostgreSQL's key detail (which includes the document id).
    pub async fn insert(&mut self, documents: &[Value]) -> Result<(), StoreError> {
        self.insert_batch(Batch::Exact(documents)).await
    }

    /// Insert raw import documents after caller validation of identity,
    /// revision and scope. Check all object keys and omit only root `_rev`.
    pub async fn insert_content(&mut self, documents: &[String]) -> Result<(), StoreError> {
        self.insert_batch(Batch::Content(documents)).await
    }

    async fn insert_batch(&mut self, batch: Batch<'_>) -> Result<(), StoreError> {
        let (query, count) = batch_query!(
            batch,
            "INSERT INTO pg_temp.shadow_snapshot (id, body)
             SELECT body->>'_id', body FROM batch"
        );
        if count > 0 {
            query
                .persistent(false)
                .execute(&mut *self.tx)
                .await
                .map_err(batch_error)?;
        }
        Ok(())
    }

    /// Register the start of one event group. Returns false if the same
    /// transaction already appeared, even after intervening groups.
    pub async fn claim_transaction(&mut self, id: &TransactionId) -> Result<bool, StoreError> {
        self.claim_group(id, &[]).await
    }

    /// Register a transaction and all its opaque event IDs in one round trip.
    /// A duplicate within or across groups returns false. Other IDs may have
    /// been inserted, so the caller must discard the rehearsal on refusal.
    pub async fn claim_group(
        &mut self,
        id: &TransactionId,
        cursors: &[String],
    ) -> Result<bool, StoreError> {
        // Keep index keys fixed-size for arbitrarily long opaque cursors.
        // A digest collision can only refuse a capture. The two namespaces
        // are independent even when an event ID equals a transaction ID.
        let result = sqlx::query(
            "INSERT INTO pg_temp.shadow_claims (is_cursor, digest)
             SELECT false, sha256($1::bytea)
             UNION ALL
             SELECT true, sha256(convert_to(token, 'UTF8')) FROM unnest($2::text[]) AS ids(token)
             ON CONFLICT DO NOTHING",
        )
        .persistent(false)
        .bind(id.as_str().as_bytes())
        .bind(cursors)
        .execute(&mut *self.tx)
        .await?;
        Ok(result.rows_affected() == 1 + cursors.len() as u64)
    }

    /// The current body for this exact id, including its variant prefix.
    pub async fn document(&mut self, id: &DocumentId) -> Result<Option<Value>, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT body FROM pg_temp.shadow_snapshot WHERE id = $1")
                .persistent(false)
                .bind(id.to_string())
                .fetch_optional(&mut *self.tx)
                .await?,
        )
    }

    /// Replay one resolved change. A missing body removes the document.
    pub async fn replace(
        &mut self,
        id: &DocumentId,
        body: Option<&Value>,
    ) -> Result<(), StoreError> {
        let statement = match body {
            Some(body) => sqlx::query(
                "INSERT INTO pg_temp.shadow_snapshot (id, body) VALUES ($1, $2)
                 ON CONFLICT (id) DO UPDATE SET body = excluded.body, matched = false",
            )
            .bind(id.to_string())
            .bind(body),
            None => sqlx::query("DELETE FROM pg_temp.shadow_snapshot WHERE id = $1")
                .bind(id.to_string()),
        };
        statement.persistent(false).execute(&mut *self.tx).await?;
        Ok(())
    }

    /// Mark each full JSONB match once. An UPDATE touches each target row at
    /// most once even when several inputs match it. A short count means
    /// a missing, different or repeated expected document. Matches in a
    /// failing batch stay marked, so callers must retain every failure.
    pub async fn compare(&mut self, documents: &[Value]) -> Result<bool, StoreError> {
        self.compare_batch(Batch::Exact(documents)).await
    }

    /// Match validated raw import documents under the same projection as
    /// [`Self::insert_content`], with the match-once semantics of [`Self::compare`].
    pub async fn compare_content(&mut self, documents: &[String]) -> Result<bool, StoreError> {
        self.compare_batch(Batch::Content(documents)).await
    }

    async fn compare_batch(&mut self, batch: Batch<'_>) -> Result<bool, StoreError> {
        // A direct join can hash the entire snapshot for each batch. Probe
        // the key once per input and consume tuple locations in this same
        // statement on the private table. O(batch * log n + JSON bytes)
        // work and O(batch) tuple locations, never saved across updates.
        let (query, count) = batch_query!(
            batch,
            "UPDATE pg_temp.shadow_snapshot SET matched = true
             WHERE ctid = ANY(ARRAY(
                 SELECT (SELECT s.ctid FROM pg_temp.shadow_snapshot AS s
                         WHERE s.id = expected.body->>'_id'
                           AND NOT s.matched AND s.body = expected.body)
                 FROM batch AS expected
             ))"
        );
        if count == 0 {
            return Ok(true);
        }
        let result = query
            .persistent(false)
            .execute(&mut *self.tx)
            .await
            .map_err(batch_error)?;
        Ok(result.rows_affected() == count as u64)
    }

    /// Count documents absent from the expected snapshot or still different,
    /// then discard all state. One final scan, independent of the batch size.
    pub async fn finish(mut self) -> Result<u64, StoreError> {
        let unmatched: i64 =
            sqlx::query_scalar("SELECT count(*) FROM pg_temp.shadow_snapshot WHERE NOT matched")
                .persistent(false)
                .fetch_one(&mut *self.tx)
                .await?;
        self.tx.rollback().await?;
        u64::try_from(unmatched).map_err(|error| invalid("shadow_snapshot.count", unmatched, error))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::ShadowRehearsal;

    /// One expected id is absent. All other ids must be marked, and the
    /// work of comparing the page must be independent of snapshot size.
    #[sqlx::test(migrations = false)]
    async fn compare_probes_only_the_batch(pool: sqlx::PgPool) {
        let mut snapshot = ShadowRehearsal::start(pool.begin().await.unwrap())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO pg_temp.shadow_snapshot (id, body)
             SELECT n::text, jsonb_build_object('_id', n::text, '_type', 'example')
             FROM generate_series(1, 100000) n",
        )
        .execute(&mut *snapshot.tx)
        .await
        .unwrap();
        let page: Vec<_> = (0..500)
            .map(|id| json!({"_id":id.to_string(),"_type":"example"}))
            .collect();
        assert!(!snapshot.compare(&page).await.unwrap());
        let raw: Vec<_> = (500..1000)
            .map(|id| json!({"_id":id.to_string(),"_type":"example","_rev":"new"}).to_string())
            .collect();
        assert!(snapshot.compare_content(&raw).await.unwrap());
        let (scanned, probes): (i64, i64) = sqlx::query_as(
            "SELECT seq_tup_read, idx_scan FROM pg_stat_xact_user_tables
             WHERE relid = 'pg_temp.shadow_snapshot'::regclass",
        )
        .fetch_one(&mut *snapshot.tx)
        .await
        .unwrap();
        assert_eq!((scanned, probes), (0, 1_000));
        assert_eq!(snapshot.finish().await.unwrap(), 100_000 - 999);
    }
}
