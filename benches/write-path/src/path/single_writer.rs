//! Fallback A's writer, implemented fairly (WPD §3.A, B8): one actor per
//! owned dataset gathers queued requests into a batch, applies them itself
//! in order on an in-memory view (so `ifRevisionID` is exact and nothing
//! conflicts spuriously), and keeps up to two batches in flight (pipeline
//! depth 2): batch k+1 executes while batch k is flushing, unless they share
//! a document, then k+1 waits for k (WPD: "while batch k is flushing"). An
//! existing transaction id is a per-item result; any other batch error
//! waits for the batches in flight, clears the view and bisects the failed
//! requests (fresh reads, depth 1) until each failure is isolated.
//!
//! - `actor`: the batch loop and the pipeline.
//! - `writer`: the writer's state, the batch read + plan, submitting.
//! - `view`: the bounded in-memory view.
//! - `settle`: answering a finished batch, bisecting a failed one.

mod actor;
mod settle;
mod view;
mod writer;

use std::sync::Arc;

use anyhow::Result;
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot, watch};

use super::outcome::CommitOutcome;
use super::plan::WriteRequest;
use crate::layout::Layout;
use crate::measure::Probe;

/// Queued requests per writer before senders wait (back-pressure).
const QUEUE: usize = 4_096;

/// A request and where its answer goes.
#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) req: WriteRequest,
    pub(crate) reply: oneshot::Sender<Result<CommitOutcome>>,
}

/// What every writer of a node needs.
#[derive(Debug, Clone)]
pub(crate) struct WriterSpec {
    /// Two commit connections (depth 2) plus one for reads.
    pub(crate) pool: PgPool,
    pub(crate) layout: Layout,
    pub(crate) probe: Arc<Probe>,
}

/// Starts the writer of `ds` under `epoch`; its queue.
pub(crate) fn spawn_writer(
    spec: WriterSpec,
    ds: i32,
    node: String,
    epoch: i64,
    stop: watch::Receiver<bool>,
) -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel(QUEUE);
    tokio::spawn(actor::run(
        writer::Writer::new(spec, ds, node, epoch),
        rx,
        stop,
    ));
    tx
}
