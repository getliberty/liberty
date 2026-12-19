//! D*'s write (WPD §6 steps 2-5): one read round trip (transaction lookup
//! plus the documents), plan in Rust, one `commit_txn` call, and the C2
//! error mapping. Writers never NOTIFY and never wait for a seq.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use liberty_value::Value;
use sqlx::PgPool;
use time::OffsetDateTime;

use super::outcome::{CommitOutcome, DbCode};
use super::plan::{DocState, PlanError, TxnPlan, WriteRequest, plan};
use crate::layout::Layout;
use crate::measure::{Probe, RoundTrips};

/// Internal `OL001` races (no client precondition) go back to the read
/// step at most this often, then answer `transactionConflictError` (WPD).
const MAX_RACE_RETRIES: usize = 3;

/// One node's D* writer.
#[derive(Debug, Clone)]
pub(crate) struct DStarWriter {
    pub(crate) pool: PgPool,
    pub(crate) layout: Layout,
    pub(crate) probe: Arc<Probe>,
    /// This node's clock offset (B5's clock-step fault).
    pub(crate) skew: time::Duration,
}

type ReadRow = (
    String,
    Option<String>,
    Option<OffsetDateTime>,
    Option<String>,
    bool,
);

impl DStarWriter {
    /// Writes `req`; every outcome a client can see is typed, anything else
    /// is an error with context.
    pub(crate) async fn write(&self, req: &WriteRequest) -> Result<CommitOutcome> {
        let has_precondition = req.docs.iter().any(|d| d.if_revision.is_some());
        for _ in 0..=MAX_RACE_RETRIES {
            let (exists, current) = self.read(req).await?;
            if exists {
                return Ok(CommitOutcome::AlreadyExists);
            }
            let now = OffsetDateTime::now_utc() + self.skew;
            let planned = match plan(
                req,
                &|id| {
                    current
                        .iter()
                        .find(|(k, _)| k == id)
                        .map(|(_, s)| s.clone())
                },
                now,
                self.layout,
            ) {
                Ok(planned) => planned,
                // The lookup above ran in the same round trip: not committed.
                Err(PlanError::RevisionMismatch) => return Ok(CommitOutcome::RevisionMismatch),
                Err(other) => return Err(anyhow!("cannot plan {}: {other:?}", req.txn)),
            };
            let Err(error) = self.commit(req, &planned).await else {
                return Ok(CommitOutcome::Committed { seq: None });
            };
            let Some(code) = DbCode::of(&error) else {
                return Err(anyhow::Error::new(error).context(format!("commit_txn {}", req.txn)));
            };
            // C2: any mapped error first asks whether the transaction exists.
            if self.lookup(req.ds, &req.txn).await? {
                return Ok(CommitOutcome::AlreadyExists);
            }
            match code {
                DbCode::RevisionPrecondition if has_precondition => {
                    return Ok(CommitOutcome::RevisionMismatch);
                }
                DbCode::RevisionPrecondition => {}
                DbCode::Contention | DbCode::TransactionExists => {
                    return Ok(CommitOutcome::Conflict);
                }
                DbCode::DocumentExists | DbCode::Fenced | DbCode::ChainViolation => {
                    return Err(
                        anyhow::Error::new(error).context(format!("commit_txn {}", req.txn))
                    );
                }
            }
        }
        Ok(CommitOutcome::Conflict)
    }

    async fn read(&self, req: &WriteRequest) -> Result<(bool, Vec<(String, DocState)>)> {
        RoundTrips::bump(&self.probe.trips.read);
        let rows: Vec<ReadRow> = sqlx::query_as(
            "SELECT w.id, d.rev, d.updated_at, d.body::text,
                    EXISTS (SELECT 1 FROM txn_index t WHERE t.dataset_id = $1 AND t.txn_id = $3)
               FROM unnest($2::text[]) AS w(id)
               LEFT JOIN documents d ON d.dataset_id = $1 AND d.id = w.id",
        )
        .bind(req.ds)
        .bind(req.ids())
        .bind(&req.txn)
        .fetch_all(&self.pool)
        .await
        .context("read step")?;
        let exists = rows.first().is_some_and(|r| r.4);
        let mut current = Vec::with_capacity(rows.len());
        for (id, rev, updated_at, body, _) in rows {
            if let (Some(rev), Some(updated_at), Some(body)) = (rev, updated_at, body) {
                let body = Value::from_slice(body.as_bytes())
                    .with_context(|| format!("stored body of {id}"))?;
                current.push((
                    id,
                    DocState {
                        rev,
                        updated_at,
                        body,
                    },
                ));
            }
        }
        Ok((exists, current))
    }

    async fn commit(&self, req: &WriteRequest, plan: &TxnPlan) -> Result<String, sqlx::Error> {
        RoundTrips::bump(&self.probe.trips.commit);
        let w = &plan.writes;
        // Family locks over the written documents' families; the bench's
        // families have one member each, so the members read are the
        // written documents at their expected revisions.
        let family: &[_] = if req.family_lock { w } else { &[] };
        sqlx::query_scalar(
            "SELECT liberty_write.commit_txn($1, $2, $3, 'write-path-bench',
                 ARRAY(SELECT DISTINCT liberty_sql.base_id(x) FROM unnest($4::text[]) AS x),
                 $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        )
        .bind(req.ds)
        .bind(&plan.txn)
        .bind(plan.at)
        .bind(family.iter().map(|d| d.id.as_str()).collect::<Vec<_>>())
        .bind(
            family
                .iter()
                .map(|d| d.expected.as_str())
                .collect::<Vec<_>>(),
        )
        .bind(w.iter().map(|_| "u").collect::<Vec<_>>())
        .bind(w.iter().map(|d| d.id.as_str()).collect::<Vec<_>>())
        .bind(w.iter().map(|d| d.expected.as_str()).collect::<Vec<_>>())
        .bind(w.iter().map(|_| plan.at).collect::<Vec<_>>())
        .bind(w.iter().map(|d| d.doc_type.as_str()).collect::<Vec<_>>())
        .bind(w.iter().map(|d| d.body.as_str()).collect::<Vec<_>>())
        .bind(w.iter().map(|d| d.shadow.as_deref()).collect::<Vec<_>>())
        .bind(&plan.mutations)
        .bind(&plan.effects)
        .fetch_one(&self.pool)
        .await
    }

    /// Whether `txn` is committed in `ds` (C2).
    pub(crate) async fn lookup(&self, ds: i32, txn: &str) -> Result<bool> {
        RoundTrips::bump(&self.probe.trips.lookup);
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM txn_index WHERE dataset_id = $1 AND txn_id = $2)",
        )
        .bind(ds)
        .bind(txn)
        .fetch_one(&self.pool)
        .await?)
    }
}
