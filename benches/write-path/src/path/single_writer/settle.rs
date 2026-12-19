//! Settling a finished batch: answer every request, NOTIFY once; on a
//! fencing error stop; on any other batch error wait for the rest in
//! flight, clear the view and bisect at depth 1 until each failing request
//! stands alone.

use anyhow::{Context, Result, anyhow};

use super::Job;
use super::actor::Pipeline;
use super::writer::{Committed, Planned, Writer, plans_of};
use crate::measure::RoundTrips;
use crate::path::batch::commit_batch;
use crate::path::outcome::{CommitOutcome, DbCode};
use crate::path::sequencer::CHANNEL;

/// How a settle ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settled {
    /// Every request of the batch was answered.
    Answered,
    /// A batch failed: the pipeline was drained, the view cleared and the
    /// failed requests bisected. Anything planned before is stale.
    Bisected,
    /// This writer's epoch is stale: it must stop.
    Fenced,
}

impl Writer {
    /// Answers a finished batch (see [`Settled`]).
    pub(crate) async fn settle(
        &mut self,
        done: Result<Committed, tokio::task::JoinError>,
        pipeline: &mut Pipeline,
    ) -> Result<Settled> {
        let (planned, result) = done.context("commit task failed")?;
        match result {
            Ok(rows) => {
                self.answer(planned, &rows);
                self.notify().await?;
                Ok(Settled::Answered)
            }
            Err(error) if DbCode::of(&error) == Some(DbCode::Fenced) => {
                self.shed(planned);
                Ok(Settled::Fenced)
            }
            Err(error) => {
                self.spec.probe.batch_failed(&error)?;
                let mut retry: Vec<Job> = planned.into_iter().map(|(job, _)| job).collect();
                while let Some(next) = pipeline.pop_front() {
                    match next.task.await {
                        Ok((later, Ok(rows))) => self.answer(later, &rows),
                        Ok((later, Err(error))) => {
                            self.spec.probe.batch_failed(&error)?;
                            retry.extend(later.into_iter().map(|(job, _)| job));
                        }
                        Err(join) => return Err(anyhow!("commit task failed: {join}")),
                    }
                }
                self.view.clear();
                if self.bisect(retry).await? {
                    Ok(Settled::Bisected)
                } else {
                    Ok(Settled::Fenced)
                }
            }
        }
    }

    /// Commits `jobs` at depth 1, halving each failed group until every
    /// failing request stands alone. False when fenced.
    async fn bisect(&mut self, jobs: Vec<Job>) -> Result<bool> {
        let mut stack = vec![jobs];
        while let Some(group) = stack.pop() {
            self.view.clear();
            let planned = self.plan_batch(group).await?;
            if planned.is_empty() {
                continue;
            }
            match commit_batch(
                &self.spec.pool,
                self.ds,
                &self.node,
                self.epoch,
                &plans_of(&planned),
            )
            .await
            {
                Ok(rows) => {
                    self.answer(planned, &rows);
                    self.notify().await?;
                }
                Err(error) if DbCode::of(&error) == Some(DbCode::Fenced) => {
                    self.shed(planned);
                    return Ok(false);
                }
                Err(error) if planned.len() == 1 => {
                    for (job, _) in planned {
                        let outcome = match DbCode::of(&error) {
                            Some(DbCode::RevisionPrecondition | DbCode::Contention) => {
                                Ok(CommitOutcome::Conflict)
                            }
                            _ => Err(anyhow!("commit_batch: {error}")),
                        };
                        self.reply(job, outcome);
                    }
                }
                Err(error) => {
                    self.spec.probe.batch_failed(&error)?;
                    let mut jobs: Vec<Job> = planned.into_iter().map(|(job, _)| job).collect();
                    let second = jobs.split_off(jobs.len() / 2);
                    stack.push(second);
                    stack.push(jobs);
                }
            }
        }
        self.view.clear();
        Ok(true)
    }

    /// A fenced batch: every request is shed, so the router retries it at
    /// the new owner (same transaction id: a committed one answers "exists").
    fn shed(&self, planned: Planned) {
        for (job, _) in planned {
            self.reply(job, Ok(CommitOutcome::Shed));
        }
    }

    /// Under A the writer is the sequencer: one NOTIFY per committed batch,
    /// in its own autocommit statement (as D*'s sequencer does).
    async fn notify(&self) -> Result<()> {
        RoundTrips::bump(&self.spec.probe.trips.notify);
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(CHANNEL)
            .bind(self.ds.to_string())
            .execute(&self.spec.pool)
            .await
            .context("writer notify")?;
        Ok(())
    }

    fn answer(&self, planned: Planned, rows: &[(i32, Option<i64>)]) {
        for (ord, (job, _)) in planned.into_iter().enumerate() {
            let seq = rows
                .iter()
                .find(|(o, _)| usize::try_from(*o).is_ok_and(|o| o == ord + 1))
                .map(|(_, s)| *s);
            let outcome = match seq {
                Some(Some(seq)) => Ok(CommitOutcome::Committed { seq: Some(seq) }),
                Some(None) => Ok(CommitOutcome::AlreadyExists),
                None => Err(anyhow!("commit_batch returned no row for item {}", ord + 1)),
            };
            self.reply(job, outcome);
        }
    }
}
