//! The writer's loop: gather a batch, plan it on the view, and keep up to
//! `DEPTH` batches in flight. A planned batch that shares a document with
//! a batch in flight is held until that batch settled (WPD §3.A: k+1 runs
//! while k is *flushing*; it must not reach a shared row first). When a
//! settle had to bisect, the held batch was planned on a view that is gone:
//! it is planned again from fresh reads.

use std::collections::{HashSet, VecDeque};

use anyhow::{Result, anyhow};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::Job;
use super::settle::Settled;
use super::writer::{Committed, Planned, Writer};

/// Requests per batch.
const MAX_BATCH: usize = 256;
/// Batches in flight (WPD §3.A: pipeline depth 2).
const DEPTH: usize = 2;

/// A batch on its way to the database.
pub(crate) struct InFlight {
    /// The documents it writes.
    pub(crate) docs: HashSet<String>,
    pub(crate) task: JoinHandle<Committed>,
}

/// The batches in flight, oldest first.
pub(crate) type Pipeline = VecDeque<InFlight>;

/// The actor. Ends on `stop` (lease lost or node killed) or when fenced;
/// queued requests are then dropped and their senders see a closed reply.
pub(crate) async fn run(mut w: Writer, rx: mpsc::Receiver<Job>, stop: watch::Receiver<bool>) {
    if let Err(error) = drive(&mut w, rx, stop).await {
        report_stop(&error);
    }
}

/// The actor has no caller to return an error to: it ends, every queued
/// sender sees a closed reply (the requester records a failure).
#[expect(
    clippy::print_stderr,
    reason = "the writer actor's terminal error goes to the run log"
)]
fn report_stop(error: &anyhow::Error) {
    eprintln!("single writer stopped: {error:#}");
}

async fn drive(
    w: &mut Writer,
    mut rx: mpsc::Receiver<Job>,
    mut stop: watch::Receiver<bool>,
) -> Result<()> {
    let mut pipeline = Pipeline::new();
    loop {
        let first = if let Some(front) = pipeline.front_mut() {
            tokio::select! {
                biased;
                done = &mut front.task => {
                    pipeline.pop_front();
                    if w.settle(done, &mut pipeline).await? == Settled::Fenced {
                        return Ok(());
                    }
                    continue;
                }
                job = rx.recv() => job,
                _ = stop.changed() => return Ok(()),
            }
        } else {
            tokio::select! {
                job = rx.recv() => job,
                _ = stop.changed() => return Ok(()),
            }
        };
        let Some(first) = first else { return Ok(()) };
        let mut jobs = vec![first];
        while jobs.len() < MAX_BATCH
            && let Ok(job) = rx.try_recv()
        {
            jobs.push(job);
        }
        w.bound_view(&pipeline);
        let mut planned = w.plan_batch(jobs).await?;
        loop {
            if planned.is_empty() {
                break;
            }
            let shares = pipeline
                .iter()
                .any(|f| shares_a_document(&planned, &f.docs));
            if !shares && pipeline.len() < DEPTH {
                break;
            }
            let oldest = pipeline
                .pop_front()
                .ok_or_else(|| anyhow!("a held batch with nothing in flight"))?;
            match w.settle(oldest.task.await, &mut pipeline).await? {
                Settled::Fenced => return Ok(()),
                Settled::Answered => {}
                Settled::Bisected => {
                    let jobs = planned.into_iter().map(|(job, _)| job).collect();
                    planned = w.plan_batch(jobs).await?;
                }
            }
        }
        if !planned.is_empty() {
            pipeline.push_back(w.submit(planned));
        }
    }
}

/// Whether a planned batch writes any of `docs`.
fn shares_a_document(planned: &Planned, docs: &HashSet<String>) -> bool {
    planned
        .iter()
        .flat_map(|(_, plan)| plan.writes.iter())
        .any(|write| docs.contains(&write.id))
}
