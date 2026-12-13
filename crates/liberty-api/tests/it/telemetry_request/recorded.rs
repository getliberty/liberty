//! A server recording into a `CapturingRecorder`, and its tenant pairs.

use std::sync::Arc;

use liberty_api::telemetry::{AttributeValue, Telemetry};
use liberty_auth::TokenAuthenticator;
use liberty_core::telemetry::{AttributeKey, Counter, TenantPlaceholder};
use liberty_core::{AuthLimits, Limits, TelemetryLimits};
use liberty_store::Store;
use liberty_testkit::{
    CapturingRecorder, Instrument, Recording, TestServer, builder_with_store, spawn_server,
};

pub(super) const QUERY_D1: &str = "/v2025-02-19/data/query/d1?query=*";
pub(super) const QUERY_ROUTE: &str = "/{version}/data/query/{dataset}";

/// Telemetry naming at most `limits.max_tenants` pairs, recording into a
/// fresh [`CapturingRecorder`].
pub(super) fn capturing(limits: TelemetryLimits) -> (Telemetry, Arc<CapturingRecorder>) {
    let recorder = Arc::new(CapturingRecorder::default());
    let telemetry = Telemetry::new(recorder.clone(), limits);
    (telemetry, recorder)
}

/// A server over `store` whose tokens are its token table, recording into
/// the returned recorder.
pub(super) async fn recorded_server(store: Store) -> (TestServer, Arc<CapturingRecorder>) {
    recorded_server_with(store, Limits::DEFAULT.telemetry).await
}

/// [`recorded_server`] naming at most `limits.max_tenants` pairs.
pub(super) async fn recorded_server_with(
    store: Store,
    limits: TelemetryLimits,
) -> (TestServer, Arc<CapturingRecorder>) {
    let (telemetry, recorder) = capturing(limits);
    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let state = builder_with_store(store)
        .auth(Arc::new(auth))
        .telemetry(telemetry)
        .build()
        .unwrap();
    (spawn_server(state).await, recorder)
}

pub(super) fn tenant_requests(recorder: &CapturingRecorder) -> Vec<Recording> {
    recorder.of(Instrument::Counter(Counter::TenantRequests))
}

pub(super) fn tenant_of(recording: &Recording) -> (AttributeValue, AttributeValue) {
    (
        recording.get(AttributeKey::LibertyProject).unwrap(),
        recording.get(AttributeKey::LibertyDataset).unwrap(),
    )
}

pub(super) const UNRESOLVED: (AttributeValue, AttributeValue) = (
    AttributeValue::Placeholder(TenantPlaceholder::Unresolved),
    AttributeValue::Placeholder(TenantPlaceholder::Unresolved),
);
