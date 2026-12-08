//! [`WebhookOutbox`]: the handle every delivery statement hangs off.

use crate::pool::TrackedPool;
use crate::store::Store;

/// The delivery worker's view of the webhook tables. Cheap to clone.
#[derive(Debug, Clone)]
pub struct WebhookOutbox {
    pub(super) pool: TrackedPool,
}

impl Store {
    /// The webhook delivery worker's statements, on the primary pool.
    pub fn webhook_outbox(&self) -> WebhookOutbox {
        WebhookOutbox {
            pool: self.pool.clone(),
        }
    }
}
