//! [`WebhookWiring`]: what the webhook workers need besides the store,
//! and [`workers`], both of them built over one store.

use std::sync::Arc;

use liberty_core::{Clock, QueryLimits, WebhookLimits};
use liberty_groq::QueryCache;
use liberty_manage::secrets::KeyProvider;
use liberty_manage::webhook::HostResolver;
use liberty_store::Store;
use rustls::ClientConfig;

use super::super::WorkerMetrics;
use super::deliver::WebhookDelivery;
use super::enqueue::WebhookEnqueue;
use super::profiles::Profiles;
use super::transport::Transport;

/// What the webhook workers need besides the store.
#[derive(Clone)]
pub(crate) struct WebhookWiring {
    /// Opens hooks' sealed secrets and headers (`LIBERTY_KEY_FILE`);
    /// without it a hook that has either fails its messages.
    pub(crate) keys: Option<Arc<dyn KeyProvider>>,
    /// Where hook hosts resolve, on every attempt.
    pub(crate) resolver: Arc<dyn HostResolver>,
    /// The TLS client configuration (public web PKI roots).
    pub(crate) tls: Arc<ClientConfig>,
    /// The process's compiled GROQ queries (`AppState::compiled_queries`),
    /// which hooks' rules compile through, kept for each hook's project.
    pub(crate) queries: Arc<QueryCache>,
    /// The limits hooks' rules compile and run under: the process's query
    /// limits (`AppState::query_limits`, host-sized), as listeners' filters.
    pub(crate) query_limits: QueryLimits,
}

/// Both workers, over `store`; the delivery worker records its attempts
/// on `metrics`.
pub(crate) fn workers(
    store: &Store,
    wiring: &WebhookWiring,
    limits: WebhookLimits,
    clock: &Arc<dyn Clock>,
    metrics: Option<WorkerMetrics>,
) -> (WebhookEnqueue, WebhookDelivery) {
    let profiles = || Profiles::new(wiring, limits.cached_hooks);
    let enqueue = WebhookEnqueue::new(store.clone(), profiles(), limits);
    let transport = Transport::new(
        wiring.resolver.clone(),
        wiring.tls.clone(),
        limits.request_timeout,
        limits.response_body_bytes,
    );
    let delivery = WebhookDelivery::new(
        store.webhook_outbox(),
        profiles(),
        transport,
        limits,
        Arc::clone(clock),
        metrics,
    );
    (enqueue, delivery)
}
