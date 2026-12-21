//! [`Hub`]: the node's listeners. It starts a dataset's tailer on its
//! first subscriber (which then lives while it has subscribers, plus
//! `ListenLimits::idle_tailer`) and the node's wake-up session on the
//! first subscriber of any dataset. Human review: concurrency and the
//! resume protocol.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use liberty_core::ListenLimits;
use liberty_store::{DatasetHandle, Materializer, Seq, Store};
use tokio::sync::oneshot;

use crate::core::delivery::{NodeBudget, SubBudget};
use crate::core::subscriber::{Live, Subscriber};
use crate::error::ListenError;
use crate::event::ResumeToken;
use crate::spec::ListenerSpec;
use crate::subscribe::resume::{Backfill, PageRows};
use crate::subscribe::{Opening, Registration, Source, Subscription};
use crate::tail::actor::{self, Command, Start, Tailer};
use crate::tail::bodies::{NodeBodies, ReplayBodies};
use crate::tail::registry::Tailers;
use crate::tail::wake;

/// The node's listeners, shared by every listen request.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    limits: ListenLimits,
    budget: NodeBudget,
    cache: Arc<NodeBodies>,
    tailers: Arc<Tailers>,
    wake_task: OnceLock<tokio::task::AbortHandle>,
}

/// A subscriber registered with its dataset's tailer.
struct Registered {
    registration: Registration,
    /// The tailer's position when it registered: live deliveries follow.
    head: Seq,
    live: Live,
    budget: SubBudget,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub")
            .field("limits", &self.inner.limits)
            .finish_non_exhaustive()
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(task) = self.wake_task.get() {
            task.abort();
        }
    }
}

impl Hub {
    /// The listeners of the datasets of `store`.
    pub fn new(store: Store, limits: ListenLimits) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                budget: NodeBudget::new(&limits),
                cache: Arc::new(NodeBodies::new(&limits)),
                limits,
                tailers: Arc::new(Tailers::new()),
                wake_task: OnceLock::new(),
            }),
        }
    }

    /// Subscribes `spec` to `ds`: live from now, or, with `resume`, from
    /// after that event when the log still has it (else [`Opening::Reset`]).
    pub async fn subscribe(
        &self,
        ds: &DatasetHandle,
        spec: ListenerSpec,
        resume: Option<ResumeToken>,
    ) -> Result<Subscription, ListenError> {
        let inner = &self.inner;
        self.start_wake_task();
        let resumed = match &resume {
            Some(token) => inner.store.seq_of(ds, &token.txn).await?,
            None => None,
        };
        let registered = self.register(ds, &spec).await?;
        let head = registered.head;
        let too_old =
            |at: Seq| head.get().saturating_sub(at.get()) > inner.limits.resume_max_events as u64;
        let (opening, backfill, skip_through) = match (resume, resumed) {
            (None, _) => (Opening::Welcome, None, head),
            (Some(token), Some(at)) if !too_old(at) => {
                // This node's tailer may lag the log (`at` > `head`): the
                // backfill reads through `at`, and live deliveries up to it
                // are skipped.
                let through = head.max(at);
                let bodies = Arc::new(ReplayBodies::new(Arc::clone(&inner.cache)));
                let backfill = Backfill {
                    store: inner.store.clone(),
                    ds: ds.clone(),
                    spec: spec.clone(),
                    bodies: Materializer::new(inner.store.clone(), ds.clone(), bodies),
                    after: Seq::from(at.get().saturating_sub(1)),
                    through,
                    page: PageRows::new(inner.limits.tail_page),
                    resumed: (at, token.document),
                    budget: registered.budget.clone(),
                };
                (Opening::Welcomeback, Some(backfill), through)
            }
            (Some(_), _) => (Opening::Reset, None, head),
        };
        Ok(Subscription::new(
            opening,
            Source {
                shape: spec.shape,
                backfill,
                backlog: VecDeque::new(),
                live: registered.live,
                skip_through,
                current: None,
                done: false,
                _registration: registered.registration,
            },
        ))
    }

    /// Registers a subscriber of `spec` with the tailer of `ds`, starting
    /// one if none runs. A tailer that stops while it registers (idle) is
    /// replaced once.
    async fn register(
        &self,
        ds: &DatasetHandle,
        spec: &ListenerSpec,
    ) -> Result<Registered, ListenError> {
        for _attempt in 0..2 {
            let tailer = self.tailer(ds).await?;
            let budget = self.inner.budget.subscriber();
            let (sub, live) = Subscriber::channel(
                spec.clone(),
                budget.clone(),
                self.inner.limits.listener_queue_transactions,
            );
            let (reply, registered) = oneshot::channel();
            if tailer
                .commands
                .send(Command::Subscribe {
                    sub,
                    commands: tailer.commands.clone(),
                    reply,
                })
                .is_err()
            {
                continue;
            }
            let Ok(registered) = registered.await else {
                tracing::debug!(
                    dataset = ds.id,
                    "a tailer stopped before it replied; retrying"
                );
                continue;
            };
            let (registration, head) = registered?;
            return Ok(Registered {
                registration,
                head,
                live,
                budget,
            });
        }
        Err(ListenError::TailerStopped)
    }

    /// The running tailer of `ds`, started at the log head if none runs;
    /// refused while a halted one's retry wait runs.
    async fn tailer(&self, ds: &DatasetHandle) -> Result<Tailer, ListenError> {
        let inner = &self.inner;
        if let Some(tailer) = inner
            .tailers
            .running(ds.id, inner.limits.halt_retry)
            .map_err(ListenError::Halted)?
        {
            return Ok(tailer);
        }
        let head = inner.store.log_head(ds).await?;
        Ok(inner.tailers.install(ds.id, || {
            actor::spawn(Start {
                store: inner.store.clone(),
                ds: ds.clone(),
                cursor: head,
                limits: inner.limits,
                cache: Arc::clone(&inner.cache),
                tailers: Arc::downgrade(&inner.tailers),
            })
        }))
    }

    fn start_wake_task(&self) {
        self.inner.wake_task.get_or_init(|| {
            let task = tokio::spawn(wake::run(
                self.inner.store.clone(),
                Arc::downgrade(&self.inner.tailers),
            ));
            task.abort_handle()
        });
    }
}
