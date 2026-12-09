//! Bounded single-worker outbound queue for PostgreSQL `NOTIFY` publishing.
//!
//! Ensures all cross-node presence publishes (including synchronous `Drop`
//! cleanup from [`PresenceSession`](super::PresenceSession)) flow through one
//! bounded channel drained sequentially by a single background worker, so:
//! - at most one read-pool connection is ever used for presence `NOTIFY`;
//! - `Drop` never spawns unbounded tasks;
//! - full queues drop cleanly with warning logs instead of blocking callers.
//!
//! Human review: concurrency.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;

use super::PresenceError;

/// Default bounded capacity of the node's outbound presence `NOTIFY` channel.
pub(super) const DEFAULT_OUTBOUND_QUEUE_CAPACITY: usize = 1_024;

/// Boxed future returned by the outbound notify sink.
pub(super) type NotifyFuture =
    Pin<Box<dyn Future<Output = Result<(), PresenceError>> + Send + 'static>>;

/// Sink invoked sequentially by the single outbound worker for each envelope.
pub(super) type NotifySink = Arc<dyn Fn(String) -> NotifyFuture + Send + Sync>;

struct WorkerState {
    rx: Option<mpsc::Receiver<String>>,
    handle: Option<AbortHandle>,
}

/// Node-wide bounded outbound queue drained by one background task.
pub(super) struct OutboundNotify {
    tx: mpsc::Sender<String>,
    sink: NotifySink,
    worker: Mutex<WorkerState>,
    started: AtomicBool,
    shutdown: watch::Sender<bool>,
    dropped: AtomicU64,
}

impl std::fmt::Debug for OutboundNotify {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutboundNotify")
            .field("started", &self.started.load(Ordering::Relaxed))
            .field("dropped", &self.dropped.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl OutboundNotify {
    pub(super) fn new(capacity: usize, sink: NotifySink) -> Self {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let (shutdown, _) = watch::channel(false);
        Self {
            tx,
            sink,
            worker: Mutex::new(WorkerState {
                rx: Some(rx),
                handle: None,
            }),
            started: AtomicBool::new(false),
            shutdown,
            dropped: AtomicU64::new(0),
        }
    }

    /// Enqueues one encoded envelope non-blockingly. Returns `true` if queued,
    /// or `false` if dropped due to backpressure or shutdown.
    pub(super) fn enqueue(&self, envelope: String) -> bool {
        if *self.shutdown.borrow() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.ensure_worker_started();
        match self.tx.try_send(envelope) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                let total = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                tracing::warn!(
                    dropped_total = total,
                    "presence outbound NOTIFY queue full; dropping cross-node event"
                );
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                let total = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                tracing::debug!(
                    dropped_total = total,
                    "presence outbound NOTIFY queue closed; dropping cross-node event"
                );
                false
            }
        }
    }

    /// Stops the background worker and closes the queue cleanly.
    pub(super) fn shutdown(&self) {
        self.shutdown.send_replace(true);
        let mut state = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        state.rx = None;
        if let Some(handle) = state.handle.take() {
            handle.abort();
        }
    }

    #[cfg(test)]
    pub(super) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn ensure_worker_started(&self) {
        if self.started.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if *self.shutdown.borrow() || state.handle.is_some() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if let Some(rx) = state.rx.take() {
            let sink = Arc::clone(&self.sink);
            let shutdown = self.shutdown.subscribe();
            let task = rt.spawn(run_worker(rx, sink, shutdown));
            state.handle = Some(task.abort_handle());
            self.started.store(true, Ordering::Release);
        }
    }
}

impl Drop for OutboundNotify {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn run_worker(
    mut rx: mpsc::Receiver<String>,
    sink: NotifySink,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        let next = tokio::select! {
            biased;
            _ = shutdown.wait_for(|closing| *closing) => break,
            msg = rx.recv() => msg,
        };
        let Some(envelope) = next else {
            break;
        };
        let res = tokio::select! {
            biased;
            _ = shutdown.wait_for(|closing| *closing) => break,
            res = (sink)(envelope) => res,
        };
        if let Err(error) = res {
            tracing::warn!(%error, "presence outbound NOTIFY publish failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use tokio::sync::Notify;

    use super::*;

    #[tokio::test]
    async fn bounded_queue_serializes_publishes_and_drops_cleanly_when_full() {
        let gate = Arc::new(Notify::new());
        let entered = Arc::new(Notify::new());
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let delivered = Arc::new(Mutex::new(Vec::new()));

        let sink_gate = Arc::clone(&gate);
        let sink_entered = Arc::clone(&entered);
        let sink_in_flight = Arc::clone(&in_flight);
        let sink_max = Arc::clone(&max_in_flight);
        let sink_delivered = Arc::clone(&delivered);

        let sink: NotifySink = Arc::new(move |msg: String| {
            let gate = Arc::clone(&sink_gate);
            let entered = Arc::clone(&sink_entered);
            let in_flight = Arc::clone(&sink_in_flight);
            let max = Arc::clone(&sink_max);
            let delivered = Arc::clone(&sink_delivered);
            Box::pin(async move {
                let current = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(current, Ordering::SeqCst);
                entered.notify_one();
                gate.notified().await;
                delivered.lock().unwrap().push(msg);
                in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            })
        });

        let queue = OutboundNotify::new(2, sink);
        // First item is dequeued by the single worker and blocks on `gate`.
        assert!(queue.enqueue("m0".into()));
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .expect("worker must start processing m0");

        // Next two items fill the capacity-2 channel; fourth & fifth drop cleanly.
        assert!(queue.enqueue("m1".into()));
        assert!(queue.enqueue("m2".into()));
        assert!(!queue.enqueue("m3".into()));
        assert!(!queue.enqueue("m4".into()));
        assert_eq!(queue.dropped(), 2);

        // Drain the 3 accepted items sequentially.
        for expected in 1..=3 {
            gate.notify_one();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while delivered.lock().unwrap().len() < expected {
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(*delivered.lock().unwrap(), vec!["m0", "m1", "m2"]);
        queue.shutdown();
    }

    #[tokio::test]
    async fn shutdown_cancels_in_flight_publish_and_rejects_further_enqueues() {
        struct DropSignal(Arc<Notify>);
        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.notify_one();
            }
        }

        let started = Arc::new(Notify::new());
        let cancelled = Arc::new(Notify::new());
        let sink_started = Arc::clone(&started);
        let sink_cancelled = Arc::clone(&cancelled);

        let sink: NotifySink = Arc::new(move |_msg: String| {
            let started = Arc::clone(&sink_started);
            let cancelled = Arc::clone(&sink_cancelled);
            Box::pin(async move {
                let _guard = DropSignal(cancelled);
                started.notify_one();
                std::future::pending::<Result<(), PresenceError>>().await
            })
        });

        let queue = OutboundNotify::new(4, sink);
        assert!(queue.enqueue("stuck".into()));
        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .expect("worker must enter sink");

        queue.shutdown();
        tokio::time::timeout(Duration::from_secs(2), cancelled.notified())
            .await
            .expect("shutdown must cancel in-flight sink cleanly");

        assert!(!queue.enqueue("after-shutdown".into()));
        assert_eq!(queue.dropped(), 1);
    }
}
