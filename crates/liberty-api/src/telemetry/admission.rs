//! Admission refusal and database pool acquire telemetry (OBS-4):
//!
//! - [`RefusedBy`]: response extension set by [`ApiError`](crate::error::ApiError)'s
//!   `IntoResponse` when a request is refused or timed out at an admission gate,
//!   read once by `telemetry::request::record_http` to increment
//!   `liberty.admission.refused` (`Counter::AdmissionRefused`) without altering
//!   any HTTP status, header or body byte.
//! - [`gate_attribute`], [`pool_name_attribute`]: build `liberty.gate` and
//!   `db.client.connection.pool.name` attributes without allocating.
//! - [`pool_observer`]: adapts a [`Recorder`] to `liberty_store::PoolObserver`
//!   so pool acquires record `db.client.connection.wait_time` and acquire
//!   timeouts record `db.client.connection.timeouts`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
use liberty_store::{PoolObserver, StatementEvent};

use super::query::record_statement;
use super::{Attribute, AttributeValue, Recorder};
use crate::admission::GateKind;

/// Response extension attached by `ApiError::into_response` when a 429/503/504
/// came from an admission gate. Never serialized onto the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RefusedBy(pub(crate) GateKind);

/// `liberty.gate` attribute for `gate`. Zero heap allocations.
pub const fn gate_attribute(gate: GateKind) -> Attribute {
    Attribute {
        key: AttributeKey::LibertyGate,
        value: AttributeValue::Static(gate.as_str()),
    }
}

/// `db.client.connection.pool.name` attribute for `pool`. Zero heap allocations.
pub const fn pool_name_attribute(pool: &'static str) -> Attribute {
    Attribute {
        key: AttributeKey::DbClientConnectionPoolName,
        value: AttributeValue::Static(pool),
    }
}

/// Records one admission refusal at `gate` on `liberty.admission.refused`.
/// Zero heap allocations.
pub(crate) fn record_refusal(recorder: &dyn Recorder, gate: GateKind) {
    recorder.add(Counter::AdmissionRefused, 1, &[gate_attribute(gate)]);
}

/// Adapts `recorder` to [`PoolObserver`] so `liberty-store` reports
/// `db.client.connection.wait_time`, `db.client.connection.timeouts`, and
/// `db.client.operation.duration` through the recording port without
/// depending on OpenTelemetry.
pub fn pool_observer(recorder: Arc<dyn Recorder>) -> Arc<dyn PoolObserver> {
    Arc::new(RecorderPoolObserver {
        recorder,
        namespace: OnceLock::new(),
    })
}

/// Process-wide bounded interner for configured database names (`db.namespace`).
/// `db.namespace` is strictly server-configured (`PgConnectOptions::get_database`),
/// never client-controlled: a production server interns one name, while test
/// binaries with hundreds of per-test `#[sqlx::test]` databases fit well below
/// this ceiling (<= 160 KiB worst case).
const MAX_INTERNED_NAMESPACES: usize = 4_096;

fn intern_namespace(name: &str) -> Option<&'static str> {
    static NAMESPACES: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut set = NAMESPACES
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(&existing) = set.get(name) {
        return Some(existing);
    }
    if set.len() >= MAX_INTERNED_NAMESPACES {
        return None;
    }
    let leaked: &'static str = Box::leak(name.into());
    set.insert(leaked);
    Some(leaked)
}

#[derive(Debug)]
struct RecorderPoolObserver {
    recorder: Arc<dyn Recorder>,
    /// Fast-path cache of this pool's database name (lock-free, zero
    /// allocations after the first statement).
    namespace: OnceLock<&'static str>,
}

impl RecorderPoolObserver {
    fn resolve_namespace(&self, ns: Option<&str>) -> Option<&'static str> {
        let ns = ns?;
        if let Some(&cached) = self.namespace.get() {
            if cached == ns {
                return Some(cached);
            }
            return intern_namespace(ns);
        }
        let interned = intern_namespace(ns)?;
        let cached = *self.namespace.get_or_init(|| interned);
        Some(if cached == ns { cached } else { interned })
    }
}

impl PoolObserver for RecorderPoolObserver {
    fn on_acquire(&self, pool: &'static str, wait: Duration) {
        self.recorder.record(
            Histogram::DbConnectionWaitTime,
            wait.as_secs_f64(),
            &[pool_name_attribute(pool)],
        );
    }

    fn on_timeout(&self, pool: &'static str) {
        self.recorder.add(
            Counter::DbConnectionTimeouts,
            1,
            &[pool_name_attribute(pool)],
        );
    }

    fn on_statement(&self, event: &StatementEvent<'_>) {
        let namespace = self.resolve_namespace(event.namespace);
        record_statement(self.recorder.as_ref(), event, namespace);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
    use liberty_store::PRIMARY_POOL_NAME;

    use super::*;

    #[derive(Debug, Default)]
    struct Spy {
        counters: Mutex<Vec<(Counter, u64, Vec<Attribute>)>>,
        histograms: Mutex<Vec<(Histogram, f64, Vec<Attribute>)>>,
    }

    impl Recorder for Spy {
        fn add(&self, counter: Counter, value: u64, attributes: &[Attribute]) {
            self.counters
                .lock()
                .unwrap()
                .push((counter, value, attributes.to_vec()));
        }

        fn record(&self, histogram: Histogram, value: f64, attributes: &[Attribute]) {
            self.histograms
                .lock()
                .unwrap()
                .push((histogram, value, attributes.to_vec()));
        }
    }

    #[test]
    fn record_refusal_emits_gate_attribute() {
        let spy = Spy::default();
        for gate in [
            GateKind::Requests,
            GateKind::Listeners,
            GateKind::QuerySlot,
            GateKind::DbPool,
            GateKind::Compute,
            GateKind::Export,
            GateKind::PeerExports,
            GateKind::CommitNode,
            GateKind::CommitDataset,
            GateKind::ResultMemory,
        ] {
            record_refusal(&spy, gate);
        }
        let recorded = spy.counters.lock().unwrap();
        assert_eq!(recorded.len(), 10);
        let gates: Vec<_> = recorded
            .iter()
            .map(|(counter, value, attrs)| {
                assert_eq!(*counter, Counter::AdmissionRefused);
                assert_eq!(*value, 1);
                assert_eq!(attrs.len(), 1);
                assert_eq!(attrs[0].key, AttributeKey::LibertyGate);
                attrs[0].value
            })
            .collect();
        assert_eq!(
            gates,
            [
                AttributeValue::Static("requests"),
                AttributeValue::Static("listeners"),
                AttributeValue::Static("query_slot"),
                AttributeValue::Static("db_pool"),
                AttributeValue::Static("compute"),
                AttributeValue::Static("export"),
                AttributeValue::Static("peer_exports"),
                AttributeValue::Static("commit_node"),
                AttributeValue::Static("commit_dataset"),
                AttributeValue::Static("result_memory"),
            ]
        );
    }

    #[test]
    fn pool_observer_records_wait_time_and_timeouts() {
        let spy = Arc::new(Spy::default());
        let observer = pool_observer(spy.clone());
        observer.on_acquire(PRIMARY_POOL_NAME, Duration::from_millis(25));
        observer.on_timeout(PRIMARY_POOL_NAME);

        let histograms = spy.histograms.lock().unwrap();
        assert_eq!(histograms.len(), 1);
        assert_eq!(histograms[0].0, Histogram::DbConnectionWaitTime);
        assert!((histograms[0].1 - 0.025).abs() < 1e-6);
        assert_eq!(
            histograms[0].2,
            [Attribute {
                key: AttributeKey::DbClientConnectionPoolName,
                value: AttributeValue::Static(PRIMARY_POOL_NAME),
            }]
        );

        let counters = spy.counters.lock().unwrap();
        assert_eq!(counters.len(), 1);
        assert_eq!(counters[0].0, Counter::DbConnectionTimeouts);
        assert_eq!(counters[0].1, 1);
        assert_eq!(
            counters[0].2,
            [Attribute {
                key: AttributeKey::DbClientConnectionPoolName,
                value: AttributeValue::Static(PRIMARY_POOL_NAME),
            }]
        );
    }

    #[test]
    fn resolve_namespace_isolates_distinct_databases_under_concurrency() {
        let names = [
            "obs5_db_alpha",
            "obs5_db_beta",
            "obs5_db_gamma",
            "obs5_db_delta",
        ];
        for _ in 0..32 {
            let observer = RecorderPoolObserver {
                recorder: Arc::new(Spy::default()),
                namespace: OnceLock::new(),
            };
            let barrier = std::sync::Barrier::new(names.len() * 2);
            std::thread::scope(|scope| {
                for i in 0..(names.len() * 2) {
                    let expected = names[i % names.len()];
                    let observer = &observer;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        let owned = expected.to_owned();
                        assert_eq!(observer.resolve_namespace(Some(&owned)), Some(expected));
                        assert_eq!(observer.resolve_namespace(Some(&owned)), Some(expected));
                    });
                }
            });
            assert_eq!(observer.resolve_namespace(None), None);
        }
    }
}
