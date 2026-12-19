//! The writer's state and its planning step: read what the view lacks and
//! which transaction ids exist (one round trip), answer early outcomes,
//! plan the rest in order on the view, and submit a planned batch.

use std::collections::HashSet;

use anyhow::{Context, Result, anyhow};
use liberty_value::Value;
use time::OffsetDateTime;

use super::actor::{InFlight, Pipeline};
use super::view::View;
use super::{Job, WriterSpec};
use crate::measure::RoundTrips;
use crate::path::batch::commit_batch;
use crate::path::outcome::CommitOutcome;
use crate::path::plan::{DocState, PlanError, TxnPlan, plan};

/// Requests and their plans, in batch order.
pub(crate) type Planned = Vec<(Job, TxnPlan)>;
/// What a commit task returns: the batch and its per-transaction seqs.
pub(crate) type Committed = (Planned, Result<Vec<(i32, Option<i64>)>, sqlx::Error>);
/// One row of the batch read: kind, id, rev, `updated_at`, body.
type ReadRow = (
    String,
    String,
    Option<String>,
    Option<OffsetDateTime>,
    Option<String>,
);

/// One dataset's writer.
pub(crate) struct Writer {
    pub(super) spec: WriterSpec,
    pub(super) ds: i32,
    pub(super) node: String,
    pub(super) epoch: i64,
    pub(super) view: View,
}

impl Writer {
    pub(crate) fn new(spec: WriterSpec, ds: i32, node: String, epoch: i64) -> Self {
        Self {
            spec,
            ds,
            node,
            epoch,
            view: View::new(),
        }
    }

    /// Keeps the view bounded (only in-flight documents survive a shrink).
    pub(crate) fn bound_view(&mut self, pipeline: &Pipeline) {
        let in_flight: HashSet<&str> = pipeline
            .iter()
            .flat_map(|f| f.docs.iter().map(String::as_str))
            .collect();
        self.view.bound(&in_flight);
    }

    /// Reads what the view lacks and which transaction ids exist (one
    /// round trip), answers early outcomes, plans the rest in order.
    pub(crate) async fn plan_batch(&mut self, jobs: Vec<Job>) -> Result<Planned> {
        let mut ids: Vec<String> = jobs
            .iter()
            .flat_map(|j| j.req.ids())
            .filter(|id| !self.view.contains(id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let txns: Vec<&str> = jobs.iter().map(|j| j.req.txn.as_str()).collect();
        RoundTrips::bump(&self.spec.probe.trips.read);
        let rows: Vec<ReadRow> = sqlx::query_as(
            "SELECT 'd', id, rev, updated_at, body::text FROM documents WHERE dataset_id = $1 AND id = ANY($2)
             UNION ALL
             SELECT 't', txn_id, NULL, NULL, NULL FROM txn_index WHERE dataset_id = $1 AND txn_id = ANY($3)",
        )
        .bind(self.ds)
        .bind(&ids)
        .bind(&txns)
        .fetch_all(&self.spec.pool)
        .await
        .context("writer read")?;
        let mut existing = HashSet::new();
        for (kind, id, rev, updated_at, body) in rows {
            match (kind.as_str(), rev, updated_at, body) {
                ("d", Some(rev), Some(updated_at), Some(body)) => {
                    let body = Value::from_slice(body.as_bytes())
                        .with_context(|| format!("stored body of {id}"))?;
                    self.view.insert(
                        id,
                        DocState {
                            rev,
                            updated_at,
                            body,
                        },
                    );
                }
                ("t", ..) => {
                    existing.insert(id);
                }
                other => return Err(anyhow!("unexpected writer read row {:?}", other.0)),
            }
        }
        let mut planned = Vec::with_capacity(jobs.len());
        for job in jobs {
            if existing.contains(&job.req.txn) {
                self.reply(job, Ok(CommitOutcome::AlreadyExists));
                continue;
            }
            let view = &self.view;
            match plan(
                &job.req,
                &|id| view.get(id).cloned(),
                OffsetDateTime::now_utc(),
                self.spec.layout,
            ) {
                Ok(p) => {
                    for write in &p.writes {
                        self.view.insert(write.id.clone(), write.state.clone());
                    }
                    planned.push((job, p));
                }
                Err(PlanError::RevisionMismatch) => {
                    self.reply(job, Ok(CommitOutcome::RevisionMismatch));
                }
                Err(other) => {
                    let txn = job.req.txn.clone();
                    self.reply(job, Err(anyhow!("cannot plan {txn}: {other:?}")));
                }
            }
        }
        Ok(planned)
    }

    /// Sends a planned batch on its own connection.
    pub(crate) fn submit(&self, planned: Planned) -> InFlight {
        RoundTrips::bump(&self.spec.probe.trips.commit);
        let docs = planned
            .iter()
            .flat_map(|(_, p)| p.writes.iter().map(|w| w.id.clone()))
            .collect();
        let (pool, ds, node, epoch) = (
            self.spec.pool.clone(),
            self.ds,
            self.node.clone(),
            self.epoch,
        );
        let task = tokio::spawn(async move {
            let result = commit_batch(&pool, ds, &node, epoch, &plans_of(&planned)).await;
            (planned, result)
        });
        InFlight { docs, task }
    }

    /// Answers `job`; a closed reply means the requester gave up (its node
    /// was killed): counted, and the requester records its own failure.
    pub(super) fn reply(&self, job: Job, outcome: Result<CommitOutcome>) {
        if job.reply.send(outcome).is_err() {
            RoundTrips::bump(&self.spec.probe.trips.orphaned);
        }
    }
}

/// The plans of a batch, in order.
pub(super) fn plans_of(planned: &Planned) -> Vec<&TxnPlan> {
    planned.iter().map(|(_, p)| p).collect()
}
