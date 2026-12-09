//! [`PresenceSubscription`] and [`PresenceRecv`]: per-subscriber bounded
//! channel with immediate lag cutoff and automatic room cleanup on [`Drop`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use liberty_core::DatasetScope;
use tokio::sync::{Notify, mpsc};

use super::hub::HubInner;

/// Outcome of receiving the next event on a [`PresenceSubscription`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenceRecv {
    /// Pre-serialized `PresenceEvent` JSON payload (shared across subscribers).
    Event(Arc<str>),
    /// Subscriber fell behind `PresenceLimits::subscriber_queue` and was cut off.
    Lagged,
    /// Subscription ended (unsubscribed or hub shut down).
    Closed,
}

/// One active presence subscription registered in a [`super::PresenceHub`] room.
///
/// Automatically unregisters itself from the room on [`Drop`].
pub struct PresenceSubscription {
    pub(super) rx: mpsc::Receiver<Arc<str>>,
    pub(super) lagged: Arc<AtomicBool>,
    pub(super) cut_off: Arc<Notify>,
    pub(super) hub: Arc<HubInner>,
    pub(super) scope: DatasetScope,
    pub(super) id: u64,
}

impl PresenceSubscription {
    /// Receives the next pre-serialized presence event JSON, or reports
    /// immediate lag cutoff / closure.
    pub async fn recv(&mut self) -> PresenceRecv {
        if self.lagged.load(Ordering::Acquire) {
            return PresenceRecv::Lagged;
        }
        tokio::select! {
            biased;
            () = self.cut_off.notified() => PresenceRecv::Lagged,
            item = self.rx.recv() => match item {
                Some(event) => PresenceRecv::Event(event),
                None if self.lagged.load(Ordering::Acquire) => PresenceRecv::Lagged,
                None => PresenceRecv::Closed,
            },
        }
    }
}

impl Drop for PresenceSubscription {
    fn drop(&mut self) {
        self.hub.remove_subscriber(&self.scope, self.id);
    }
}
