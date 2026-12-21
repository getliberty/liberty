//! [`Workers`]: one node's worker pair, driven by hand, and the
//! [`limits`] they run under.

use std::time::Duration;

use liberty_core::{WebhookId, WebhookLimits};

use super::super::super::{PeriodicTask, TickOutcome};
use super::super::deliver::WebhookDelivery;
use super::super::enqueue::WebhookEnqueue;
use super::harness::{Lake, messages};

/// Fast retries and short timeouts; otherwise the defaults.
pub(super) fn limits() -> WebhookLimits {
    WebhookLimits {
        request_timeout: Duration::from_secs(2),
        retry_delay: Duration::from_millis(1),
        ..WebhookLimits::DEFAULT
    }
}

/// One node's workers.
pub(super) struct Workers {
    pub(super) enqueue: WebhookEnqueue,
    pub(super) deliver: WebhookDelivery,
}

impl Workers {
    /// One enqueue pass and one delivery pass, its attempts finished;
    /// whether either has more.
    pub(super) async fn pass(&mut self) -> bool {
        let more = self.step().await;
        self.deliver.drain().await.expect("the attempts in flight");
        more
    }

    /// One enqueue pass and one delivery pass, as a node runs them: slow
    /// attempts stay in flight.
    pub(super) async fn step(&mut self) -> bool {
        let enqueued = self.enqueue.tick().await.expect("enqueue pass");
        let delivered = self.deliver.tick().await.expect("delivery pass");
        enqueued == TickOutcome::MoreWork || delivered == TickOutcome::MoreWork
    }

    /// Passes until `done` holds (at most 5 s).
    pub(super) async fn until(&mut self, mut done: impl FnMut() -> bool) {
        for _ in 0..500 {
            self.pass().await;
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the webhook workers never got there");
    }
}

impl Workers {
    /// Passes until every message of `hook` is `status` (at most 5 s).
    pub(super) async fn until_all(&mut self, lake: &Lake, hook: &WebhookId, status: &str) {
        for _ in 0..500 {
            self.pass().await;
            let all = messages(lake, hook).await;
            if !all.is_empty() && all.iter().all(|(each, _)| each == status) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the messages of {hook} never all became {status}");
    }
}
