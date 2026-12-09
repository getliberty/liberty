//! [`PresenceHub`]: dataset-scoped rooms, zero-copy `Arc<str>` fan-out,
//! bounded per-subscriber queues with immediate lag cutoff, and lazy startup
//! of the node's cross-node transport listener. Human review: concurrency.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use liberty_core::{DatasetScope, PresenceLimits};
use liberty_store::Store;
use liberty_wire::presence::PresenceEvent;
use smallvec::SmallVec;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::AbortHandle;

use super::error::PresenceError;
use super::session::PresenceSession;
use super::subscription::PresenceSubscription;
use super::transport::{LocalPresenceTransport, PgNotifyPresenceTransport, PresenceTransport};

/// One local subscriber registered in a dataset room.
struct SubscriberEntry {
    tx: mpsc::Sender<Arc<str>>,
    lagged: Arc<AtomicBool>,
    cut_off: Arc<Notify>,
}

/// Subscribers listening on one `(project_id, dataset_name)` room.
#[derive(Default)]
struct Room {
    subscribers: HashMap<u64, SubscriberEntry>,
}

/// Shared state behind [`PresenceHub`].
pub(super) struct HubInner {
    limits: PresenceLimits,
    transport: Arc<dyn PresenceTransport>,
    rooms: RwLock<HashMap<DatasetScope, Room>>,
    next_id: AtomicU64,
    inbound_task: OnceLock<Option<AbortHandle>>,
    shutdown: watch::Sender<bool>,
}

impl Drop for HubInner {
    fn drop(&mut self) {
        self.shutdown.send_replace(true);
        if let Some(Some(handle)) = self.inbound_task.get() {
            handle.abort();
        }
        self.transport.shutdown();
    }
}

/// Point-in-time counts of active Studio live presence rooms and sockets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresenceStats {
    /// Active local presence WebSocket subscribers across all rooms.
    pub active_sockets: u64,
    /// Non-empty dataset rooms currently tracked by this node.
    pub active_rooms: u64,
}

/// Node-wide Studio live presence hub shared by every WebSocket handler.
#[derive(Clone)]
pub struct PresenceHub {
    pub(super) inner: Arc<HubInner>,
}

impl std::fmt::Debug for PresenceHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PresenceHub")
            .field("limits", &self.inner.limits)
            .field("transport", &self.inner.transport)
            .finish_non_exhaustive()
    }
}

impl PresenceHub {
    /// Creates a local-only presence hub (no PostgreSQL `LISTEN` connection).
    pub fn local(limits: PresenceLimits) -> Self {
        Self::with_transport(Arc::new(LocalPresenceTransport), limits)
    }

    /// Creates a horizontally scalable presence hub backed by PostgreSQL
    /// `LISTEN`/`NOTIFY` (started lazily on first subscription).
    pub fn pg(store: Store, limits: PresenceLimits) -> Self {
        Self::with_transport(Arc::new(PgNotifyPresenceTransport::new(store)), limits)
    }

    /// Creates a presence hub over a custom [`PresenceTransport`].
    pub fn with_transport(transport: Arc<dyn PresenceTransport>, limits: PresenceLimits) -> Self {
        let (shutdown, _) = watch::channel(false);
        Self {
            inner: Arc::new(HubInner {
                limits,
                transport,
                rooms: RwLock::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                inbound_task: OnceLock::new(),
                shutdown,
            }),
        }
    }

    /// Operational budgets enforced by this hub.
    pub fn limits(&self) -> &PresenceLimits {
        &self.inner.limits
    }

    /// Point-in-time room and subscriber counts on this node. `O(rooms)`.
    pub fn stats(&self) -> PresenceStats {
        let rooms = self.inner.read_rooms();
        let active_rooms = rooms.len() as u64;
        let active_sockets = rooms
            .values()
            .map(|room| room.subscribers.len() as u64)
            .sum();
        PresenceStats {
            active_sockets,
            active_rooms,
        }
    }

    /// Signals every active WebSocket handler to close cleanly and stops the
    /// background inbound and outbound transport workers (if started).
    pub fn shutdown(&self) {
        self.inner.shutdown.send_replace(true);
        if let Some(Some(handle)) = self.inner.inbound_task.get() {
            handle.abort();
        }
        self.inner.transport.shutdown();
    }

    /// Returns a watch receiver that turns `true` when [`Self::shutdown`] runs.
    pub fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.inner.shutdown.subscribe()
    }

    /// Opens an RAII [`PresenceSession`] for an authenticated user on `scope`.
    pub fn open_session(&self, scope: DatasetScope, user_id: String) -> PresenceSession {
        PresenceSession::new(self.clone(), scope, user_id)
    }

    /// Serializes `event` once into `Arc<str>`, delivers immediately to all
    /// local subscribers on `scope`, and publishes to sibling nodes via the
    /// configured [`PresenceTransport`].
    pub async fn publish(
        &self,
        scope: &DatasetScope,
        event: &PresenceEvent,
    ) -> Result<(), PresenceError> {
        let serialized = serde_json::to_string(event)?;
        let max = self.inner.limits.max_event_bytes;
        if serialized.len() > max {
            return Err(PresenceError::EventTooLarge {
                bytes: serialized.len(),
                max,
            });
        }
        let shared: Arc<str> = serialized.into();
        self.inner.deliver_local(scope, &shared);
        self.inner.transport.publish(scope, shared).await
    }

    /// Registers one subscriber in `scope`'s room, lazily starting the
    /// cross-node inbound listener on first subscription.
    pub(super) fn subscribe(&self, scope: &DatasetScope) -> (u64, PresenceSubscription) {
        self.ensure_inbound_started();
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(self.inner.limits.subscriber_queue.max(1));
        let lagged = Arc::new(AtomicBool::new(false));
        let cut_off = Arc::new(Notify::new());
        {
            let mut rooms = self.inner.write_rooms();
            rooms.entry(scope.clone()).or_default().subscribers.insert(
                id,
                SubscriberEntry {
                    tx,
                    lagged: Arc::clone(&lagged),
                    cut_off: Arc::clone(&cut_off),
                },
            );
        }
        let sub = PresenceSubscription {
            rx,
            lagged,
            cut_off,
            hub: Arc::clone(&self.inner),
            scope: scope.clone(),
            id,
        };
        (id, sub)
    }

    pub(super) fn remove_subscriber(&self, scope: &DatasetScope, id: u64) {
        self.inner.remove_subscriber(scope, id);
    }

    pub(super) fn deliver_local_raw(&self, scope: &DatasetScope, event_json: &Arc<str>) {
        self.inner.deliver_local(scope, event_json);
    }

    pub(super) fn transport(&self) -> &Arc<dyn PresenceTransport> {
        &self.inner.transport
    }

    fn ensure_inbound_started(&self) {
        self.inner.inbound_task.get_or_init(|| {
            let weak = Arc::downgrade(&self.inner);
            let deliver = Arc::new(move |scope: &DatasetScope, event_json: Arc<str>| {
                if let Some(hub) = weak.upgrade() {
                    hub.deliver_local(scope, &event_json);
                }
            });
            self.inner.transport.spawn_inbound(deliver)
        });
    }
}

impl HubInner {
    fn read_rooms(&self) -> RwLockReadGuard<'_, HashMap<DatasetScope, Room>> {
        self.rooms.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_rooms(&self) -> RwLockWriteGuard<'_, HashMap<DatasetScope, Room>> {
        self.rooms.write().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn remove_subscriber(&self, scope: &DatasetScope, id: u64) {
        let mut rooms = self.write_rooms();
        if let Some(room) = rooms.get_mut(scope) {
            room.subscribers.remove(&id);
            if room.subscribers.is_empty() {
                rooms.remove(scope);
            }
        }
    }

    /// Zero-copy fan-out of a pre-serialized event to every subscriber in
    /// `scope`. Lagged or closed subscribers are evicted cleanly.
    pub(super) fn deliver_local(&self, scope: &DatasetScope, event_json: &Arc<str>) {
        let mut evict: SmallVec<[u64; 4]> = SmallVec::new();
        {
            let rooms = self.read_rooms();
            let Some(room) = rooms.get(scope) else {
                return;
            };
            for (&id, entry) in &room.subscribers {
                match entry.tx.try_send(Arc::clone(event_json)) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        entry.lagged.store(true, Ordering::Release);
                        entry.cut_off.notify_one();
                        evict.push(id);
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        evict.push(id);
                    }
                }
            }
        }
        if !evict.is_empty() {
            let mut rooms = self.write_rooms();
            if let Some(room) = rooms.get_mut(scope) {
                for id in evict {
                    room.subscribers.remove(&id);
                }
                if room.subscribers.is_empty() {
                    rooms.remove(scope);
                }
            }
        }
    }
}
