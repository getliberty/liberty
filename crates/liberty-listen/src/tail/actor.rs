//! The dataset tailer: one task per dataset with listeners on this node,
//! the shell around [`DatasetCore`] (W5 brief §1.3, §2.1). It serializes
//! commands and log reads, so a subscriber registered between two
//! transactions receives exactly the later ones. It reads `seq > cursor`
//! when woken (`NOTIFY`) and on every poll tick, never per command; the
//! log is the truth, a wake-up only a hint. An idle tailer delivers
//! nothing, so its cursor is moved to the log head when a subscriber
//! arrives. On exit (idle, halted or panicked) it leaves the hub's map,
//! a halt leaving its reason for `halt_retry`. Human review: concurrency.

use std::sync::{Arc, Weak};

use liberty_core::ListenLimits;
use liberty_store::{DatasetHandle, LogEntry, LogError, Materializer, Seq, Store, StoreError};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior};

use crate::core::dataset::DatasetCore;
use crate::core::slots::Key;
use crate::core::subscriber::Subscriber;
use crate::error::HaltReason;
use crate::event::decoded::decode;
use crate::tail::bodies::NodeBodies;
use crate::tail::registry::Tailers;

/// Where a registered subscriber starts: its key, and the position after
/// which it receives transactions.
pub(crate) type Registered = Result<(Key, Seq), StoreError>;

/// What a tailer is asked to do between two reads.
pub(crate) enum Command {
    /// Register a subscriber.
    Subscribe {
        sub: Subscriber,
        reply: oneshot::Sender<Registered>,
    },
    /// Remove a subscriber (its stream was dropped).
    Unsubscribe(Key),
}

/// A running tailer, as the hub holds it.
#[derive(Clone)]
pub(crate) struct Tailer {
    pub(crate) commands: mpsc::UnboundedSender<Command>,
    pub(crate) wake: Arc<Notify>,
    pub(crate) bodies: Arc<Materializer>,
}

impl Tailer {
    /// Whether `self` and `other` are the same task.
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.wake, &other.wake)
    }
}

/// What a tailer is started with.
pub(crate) struct Start {
    pub(crate) store: Store,
    pub(crate) ds: DatasetHandle,
    /// The log head: it delivers what follows.
    pub(crate) cursor: Seq,
    pub(crate) limits: ListenLimits,
    pub(crate) cache: Arc<NodeBodies>,
    pub(crate) tailers: Weak<Tailers>,
}

/// Starts the tailer `start` describes.
pub(crate) fn spawn(start: Start) -> Tailer {
    let (commands, inbox) = mpsc::unbounded_channel();
    let tailer = Tailer {
        commands,
        wake: Arc::new(Notify::new()),
        bodies: Arc::new(Materializer::new(
            start.store.clone(),
            start.ds.clone(),
            start.cache,
        )),
    };
    let shell = Shell {
        store: start.store,
        ds: start.ds.clone(),
        limits: start.limits,
        core: DatasetCore::new(start.cursor),
        wake: Arc::clone(&tailer.wake),
        bodies: Arc::clone(&tailer.bodies),
    };
    let running = tokio::spawn(shell.run(inbox));
    let (ds, me, tailers) = (start.ds.id, tailer.clone(), start.tailers);
    tokio::spawn(async move {
        let halted = match running.await {
            Ok(halted) => halted,
            Err(error) => {
                // Its subscribers' queues closed with no end recorded:
                // their streams end `Interrupted`.
                tracing::error!(dataset = ds, %error, "a listener tailer panicked or was cancelled");
                None
            }
        };
        if let Some(tailers) = tailers.upgrade() {
            tailers.retire(ds, &me, halted);
        }
    });
    tailer
}

struct Shell {
    store: Store,
    ds: DatasetHandle,
    limits: ListenLimits,
    core: DatasetCore,
    wake: Arc<Notify>,
    bodies: Arc<Materializer>,
}

/// Why a read pass stopped early.
enum Stop {
    /// Reading failed; the next wake-up or tick retries.
    Retry(StoreError),
    /// History retention pruned the log past the cursor: reset active
    /// listeners and advance the cursor instead of halting.
    Pruned { after: u64, through: u64 },
    /// The log cannot be delivered.
    Halt(HaltReason),
}

impl Shell {
    /// Runs until idle for `idle_tailer`, the hub is gone, or the log
    /// halts (returned).
    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Command>) -> Option<HaltReason> {
        let mut poll = tokio::time::interval(self.limits.tailer_poll);
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut idle_since = None;
        loop {
            let wake = Arc::clone(&self.wake);
            let read = tokio::select! {
                biased;
                command = inbox.recv() => {
                    let command = command?;
                    self.command(command).await;
                    while let Ok(command) = inbox.try_recv() {
                        self.command(command).await;
                    }
                    false
                }
                () = wake.notified() => true,
                _ = poll.tick() => true,
            };
            if self.core.is_idle() {
                let since = *idle_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= self.limits.idle_tailer {
                    return None;
                }
                continue;
            }
            idle_since = None;
            if read && let Err(reason) = self.read_now().await {
                return Some(reason);
            }
        }
    }

    /// One read pass; a halt ends every subscriber and is returned.
    async fn read_now(&mut self) -> Result<(), HaltReason> {
        match self.read().await {
            Ok(()) => Ok(()),
            Err(Stop::Retry(error)) => {
                tracing::warn!(
                    dataset = self.ds.id, error.type = %error.error_type(), %error,
                    "reading the log for listeners failed; retrying at the next wake-up or poll"
                );
                Ok(())
            }
            Err(Stop::Pruned { after, through }) => {
                tracing::warn!(
                    dataset = self.ds.id,
                    after,
                    through,
                    "listener tailer fell behind history retention; resetting active listeners and advancing cursor"
                );
                self.core.reset_past_pruned(after, through);
                Ok(())
            }
            Err(Stop::Halt(reason)) => {
                tracing::error!(dataset = self.ds.id, %reason, "listening to the dataset halted");
                self.core.halt(&reason);
                Err(reason)
            }
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Subscribe { sub, reply } => {
                let registered = self.subscribe(sub).await;
                if let Err(Ok((key, _))) = reply.send(registered) {
                    // The subscribing request went away before the reply.
                    self.core.unsubscribe(key);
                }
            }
            Command::Unsubscribe(key) => {
                self.core.unsubscribe(key);
            }
        }
    }

    /// Registers `sub`; an idle core first moves to the log head (it
    /// delivered nothing while idle, so its cursor is stale).
    async fn subscribe(&mut self, sub: Subscriber) -> Registered {
        if self.core.is_idle() {
            let head = self.store.log_head(&self.ds).await?;
            self.core.skip_to(head);
        }
        Ok(self.core.subscribe(sub))
    }

    /// Reads and delivers pages until the log has no more.
    async fn read(&mut self) -> Result<(), Stop> {
        loop {
            let page = self.page().await?;
            let full = page.len() >= self.limits.tail_page as usize;
            for entry in page {
                let txn = Arc::new(decode(entry).map_err(Stop::Halt)?);
                let required = self.core.body_filter();
                let filled = self.bodies.fill(&txn, |doc| required(&doc.id_text)).await;
                drop(required);
                filled?;
                self.core.deliver(&txn);
            }
            if !full {
                return Ok(());
            }
        }
    }

    /// The next page after the cursor, gap-free (`Store::follow_log`).
    async fn page(&self) -> Result<Vec<LogEntry>, Stop> {
        self.store
            .follow_log(&self.ds, self.core.cursor(), self.limits.tail_page)
            .await
            .map_err(Stop::from)
    }
}

impl From<LogError> for Stop {
    fn from(error: LogError) -> Self {
        match error {
            LogError::Pruned { after, through } => Self::Pruned { after, through },
            LogError::Corrupt(reason) => Self::Halt(reason),
            LogError::Transient(error) => Self::Retry(error),
        }
    }
}
