//! Cross-node presence fan-out port ([`PresenceTransport`]) and adapters:
//! [`LocalPresenceTransport`] (in-process) and [`PgNotifyPresenceTransport`]
//! (one shared PostgreSQL `LISTEN` session and one bounded sequential `NOTIFY`
//! worker per node with own-echo suppression and jittered exponential backoff).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use liberty_core::{DatasetName, DatasetScope, PresenceLimits, ProjectId};
use liberty_store::{PresenceNotification, Store};
use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::PresenceError;
use super::outbound::{DEFAULT_OUTBOUND_QUEUE_CAPACITY, NotifySink, OutboundNotify};
use crate::tail::wake::{REOPEN, STABLE};

/// Callback invoked by an inbound transport whenever a sibling node publishes
/// a pre-serialized presence event for a dataset.
pub type InboundDeliver = Arc<dyn Fn(&DatasetScope, Arc<str>) + Send + Sync>;

/// Boxed future returned by [`PresenceTransport::publish`].
pub type PublishFuture<'a> = Pin<Box<dyn Future<Output = Result<(), PresenceError>> + Send + 'a>>;

/// Cross-node transport port for Studio live presence.
///
/// The origin node always delivers locally before invoking [`Self::publish`];
/// remote transports MUST suppress their own echo when receiving back their
/// published messages.
pub trait PresenceTransport: std::fmt::Debug + Send + Sync + 'static {
    /// Publishes a pre-serialized `PresenceEvent` JSON payload to sibling nodes.
    fn publish<'a>(&'a self, scope: &'a DatasetScope, event_json: Arc<str>) -> PublishFuture<'a>;

    /// Best-effort synchronous enqueue used by [`PresenceSession`](super::PresenceSession)'s
    /// `Drop` path so teardown never spawns uncapped background tasks or blocks.
    fn try_publish(&self, _scope: &DatasetScope, _event_json: Arc<str>) {}

    /// Stops any transport-owned background workers cleanly.
    fn shutdown(&self) {}

    /// Starts receiving remote events and forwarding them to `deliver`.
    /// Returns an [`AbortHandle`] if a background task was spawned.
    fn spawn_inbound(&self, deliver: InboundDeliver) -> Option<AbortHandle>;
}

/// Single-node / test transport: no remote I/O, no PostgreSQL connection.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalPresenceTransport;

impl PresenceTransport for LocalPresenceTransport {
    fn publish<'a>(&'a self, _scope: &'a DatasetScope, _event_json: Arc<str>) -> PublishFuture<'a> {
        Box::pin(async { Ok(()) })
    }

    fn spawn_inbound(&self, _deliver: InboundDeliver) -> Option<AbortHandle> {
        None
    }
}

#[derive(Debug)]
struct PgNotifyInner {
    store: Store,
    node_id: Arc<str>,
    outbound: OutboundNotify,
}

/// Multi-node PostgreSQL `LISTEN`/`NOTIFY` transport.
///
/// Opens one shared `LISTEN liberty_presence` connection per node (started
/// lazily on first presence subscription) and drains outbound compact envelopes
/// `{n, p, d, e}` strictly capped below PostgreSQL's 8000-byte `NOTIFY` limit
/// through a single bounded channel + sequential worker task.
#[derive(Debug, Clone)]
pub struct PgNotifyPresenceTransport {
    inner: Arc<PgNotifyInner>,
}

impl PgNotifyPresenceTransport {
    /// Creates a PostgreSQL `LISTEN`/`NOTIFY` transport with a unique node id.
    pub fn new(store: Store) -> Self {
        let node_id: Arc<str> = Uuid::now_v7().simple().to_string().into();
        let notify_store = store.clone();
        let sink: NotifySink = Arc::new(move |envelope: String| {
            let store = notify_store.clone();
            Box::pin(async move {
                store
                    .notify_presence(&envelope)
                    .await
                    .map_err(|err| PresenceError::Transport(err.to_string()))
            })
        });
        let outbound = OutboundNotify::new(DEFAULT_OUTBOUND_QUEUE_CAPACITY, sink);
        Self {
            inner: Arc::new(PgNotifyInner {
                store,
                node_id,
                outbound,
            }),
        }
    }

    /// Unique identifier of this node instance (used to suppress own echoes).
    pub fn node_id(&self) -> &str {
        &self.inner.node_id
    }

    fn build_envelope(
        &self,
        scope: &DatasetScope,
        event_json: &str,
    ) -> Result<String, PresenceError> {
        let envelope = encode_envelope(
            &self.inner.node_id,
            scope.project.as_str(),
            scope.dataset.as_str(),
            event_json,
        )?;
        if envelope.len() >= PresenceLimits::PG_NOTIFY_MAX_BYTES {
            return Err(PresenceError::EventTooLarge {
                bytes: envelope.len(),
                max: PresenceLimits::PG_NOTIFY_MAX_BYTES - 1,
            });
        }
        Ok(envelope)
    }
}

impl PresenceTransport for PgNotifyPresenceTransport {
    fn publish<'a>(&'a self, scope: &'a DatasetScope, event_json: Arc<str>) -> PublishFuture<'a> {
        let result = self.build_envelope(scope, &event_json).map(|envelope| {
            self.inner.outbound.enqueue(envelope);
        });
        Box::pin(std::future::ready(result))
    }

    fn try_publish(&self, scope: &DatasetScope, event_json: Arc<str>) {
        match self.build_envelope(scope, &event_json) {
            Ok(envelope) => {
                self.inner.outbound.enqueue(envelope);
            }
            Err(error) => {
                tracing::warn!(
                    project = %scope.project,
                    dataset = %scope.dataset,
                    %error,
                    "dropping invalid presence event on synchronous publish"
                );
            }
        }
    }

    fn shutdown(&self) {
        self.inner.outbound.shutdown();
    }

    fn spawn_inbound(&self, deliver: InboundDeliver) -> Option<AbortHandle> {
        let store = self.inner.store.clone();
        let node_id = Arc::clone(&self.inner.node_id);
        let task = tokio::spawn(run_inbound(store, node_id, deliver));
        Some(task.abort_handle())
    }
}

#[derive(Deserialize)]
struct InboundEnvelope {
    n: String,
    p: ProjectId,
    d: DatasetName,
    e: Box<RawValue>,
}

/// Encodes `{n, p, d, e}` without re-parsing or re-serializing `event_json`.
fn encode_envelope(
    node_id: &str,
    project: &str,
    dataset: &str,
    event_json: &str,
) -> Result<String, serde_json::Error> {
    let n = serde_json::to_string(node_id)?;
    let p = serde_json::to_string(project)?;
    let d = serde_json::to_string(dataset)?;
    let mut out = String::with_capacity(28 + n.len() + p.len() + d.len() + event_json.len());
    out.push_str(r#"{"n":"#);
    out.push_str(&n);
    out.push_str(r#","p":"#);
    out.push_str(&p);
    out.push_str(r#","d":"#);
    out.push_str(&d);
    out.push_str(r#","e":"#);
    out.push_str(event_json);
    out.push('}');
    Ok(out)
}

/// Runs the node's single PostgreSQL `LISTEN liberty_presence` loop with
/// jittered exponential backoff on reconnect.
async fn run_inbound(store: Store, node_id: Arc<str>, deliver: InboundDeliver) {
    let mut retry = REOPEN.retry();
    loop {
        let mut session = match store.presence_notifications().await {
            Ok(session) => session,
            Err(error) => {
                let delay = retry.next_delay();
                tracing::error!(
                    %error,
                    retry_in = ?delay,
                    "opening presence LISTEN session failed; retrying"
                );
                tokio::time::sleep(delay).await;
                continue;
            }
        };
        let opened = tokio::time::Instant::now();
        let error = loop {
            match session.next().await {
                Ok(PresenceNotification::Payload(payload)) => {
                    dispatch_payload(&payload, &node_id, &deliver);
                }
                Ok(PresenceNotification::Reconnected) => {
                    tracing::info!("presence LISTEN session reconnected");
                }
                Err(error) => break error,
            }
        };
        if opened.elapsed() >= STABLE {
            retry.reset();
        }
        let delay = retry.next_delay();
        tracing::error!(
            %error,
            retry_in = ?delay,
            "presence LISTEN session failed; reopening"
        );
        tokio::time::sleep(delay).await;
    }
}

fn dispatch_payload(payload: &str, self_node_id: &str, deliver: &InboundDeliver) {
    let envelope: InboundEnvelope = match serde_json::from_str(payload) {
        Ok(env) => env,
        Err(error) => {
            tracing::warn!(%error, "ignoring unparsable presence NOTIFY payload");
            return;
        }
    };
    if envelope.n == self_node_id {
        return;
    }
    let scope = DatasetScope {
        project: envelope.p,
        dataset: envelope.d,
    };
    deliver(&scope, Arc::from(envelope.e.get()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_round_trips_and_suppresses_own_echo() {
        let event = r#"{"type":"rollCall","i":"u1","session":"s1"}"#;
        let encoded = encode_envelope("node-a", "proj1", "prod", event).unwrap();
        let mut seen = Vec::new();
        let seen_cell = Arc::new(std::sync::Mutex::new(Vec::new()));
        let deliver_seen = Arc::clone(&seen_cell);
        let deliver: InboundDeliver = Arc::new(move |scope, ev| {
            deliver_seen
                .lock()
                .unwrap()
                .push((scope.clone(), ev.to_string()));
        });

        // Own echo is suppressed.
        dispatch_payload(&encoded, "node-a", &deliver);
        assert!(seen_cell.lock().unwrap().is_empty());

        // Remote node receives the exact pre-serialized event JSON.
        dispatch_payload(&encoded, "node-b", &deliver);
        seen.extend(seen_cell.lock().unwrap().drain(..));
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0.project.as_str(), "proj1");
        assert_eq!(seen[0].0.dataset.as_str(), "prod");
        assert_eq!(seen[0].1, event);
    }
}
