//! Which requests name a tenant pair: never a spray, at most the cap.

use http::StatusCode;
use liberty_api::telemetry::AttributeValue;
use liberty_core::telemetry::{AttributeKey, Counter, Histogram, TenantPlaceholder};
use liberty_core::{AclMode, DatasetScope, Limits, TelemetryLimits};
use liberty_testkit::Instrument;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::recorded::{
    QUERY_D1, UNRESOLVED, recorded_server, recorded_server_with, tenant_of, tenant_requests,
};
use crate::data::lake::{GLOBAL_HOST, HOST, dataset_in, store};

#[sqlx::test]
async fn unknown_datasets_never_create_tenant_series(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    // A dataset the anonymous caller may not read: its listener answers
    // 200 with a `channelError`, its query 200 with nothing.
    let private = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "secret".parse().unwrap(),
    };
    dataset_in(&store, &private, AclMode::Private).await;
    let (server, recorder) = recorded_server(store).await;
    for n in 0..5 {
        // Unknown datasets of a real project, endpoints that answer 2xx
        // for any name or without access, and an unknown project host.
        let guess = format!("guess{n}");
        let v = "/v2025-02-19";
        for path in [
            format!("{v}/data/query/{guess}?query=*"),
            format!("{v}/data/doc/{guess}/a"),
            format!("{v}/data/ping/{guess}"),
            format!("{v}/projects/p1/datasets/{guess}/acl"),
        ] {
            server.get(HOST, &path).await;
            server
                .get(GLOBAL_HOST, &path.replace("/p1/", &format!("/{guess}/")))
                .await;
        }
        for path in [
            format!("{v}/data/listen/{guess}?query=*"),
            format!("{v}/data/live/events/{guess}"),
            format!("{v}/projects/p1/datasets/{guess}/live/events"),
            format!("{v}/data/listen/secret?query=*"),
            format!("{v}/data/live/events/secret"),
        ] {
            drop(server.open_stream(HOST, &path, &[]).await);
        }
        let host = format!("{guess}.localhost");
        server.get(&host, QUERY_D1).await;
        server.get(&host, "/v2025-02-19/data/ping/d1").await;
        server
            .get(HOST, "/v2025-02-19/data/query/secret?query=*")
            .await;
        server.get(HOST, "/v2025-02-19/data/doc/secret/a").await;
    }
    let sprayed = tenant_requests(&recorder);
    assert!(sprayed.len() >= 5 * 12, "{sprayed:?}");
    for recording in &sprayed {
        assert_eq!(tenant_of(recording), UNRESOLVED, "{recording:?}");
    }

    // A success on a real pair names it, from then on.
    recorder.clear();
    assert_eq!(server.get(HOST, QUERY_D1).await.status, StatusCode::OK);
    assert_eq!(
        server.get(HOST, "/v2025-02-19/data/ping/d1").await.status,
        StatusCode::OK
    );
    server.shutdown().await;
    let named = tenant_requests(&recorder);
    assert_eq!(named.len(), 2, "{named:?}");
    for recording in &named {
        assert_eq!(
            tenant_of(recording),
            (AttributeValue::Tenant("p1"), AttributeValue::Tenant("d1"))
        );
    }
    assert_eq!(
        named[0].get(AttributeKey::LibertyEndpointFamily),
        Some(AttributeValue::Static("data"))
    );
    assert_eq!(
        named[0].get(AttributeKey::LibertyOutcome),
        Some(AttributeValue::Static("ok"))
    );
    let durations = recorder.of(Instrument::Histogram(Histogram::TenantRequestDuration));
    assert_eq!(durations.len(), 2, "{durations:?}");
}

/// A proven pair past the cap records as `_overflow` and counts
/// `liberty.tenant.overflow`; the admitted pair keeps its name.
#[sqlx::test]
async fn a_proven_pair_past_the_cap_overflows(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let second = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d2".parse().unwrap(),
    };
    dataset_in(&store, &second, AclMode::Public).await;
    let limits = TelemetryLimits {
        max_tenants: 1,
        ..Limits::DEFAULT.telemetry
    };
    let (server, recorder) = recorded_server_with(store, limits).await;
    for path in [QUERY_D1, "/v2025-02-19/data/query/d2?query=*", QUERY_D1] {
        assert_eq!(server.get(HOST, path).await.status, StatusCode::OK);
    }
    server.shutdown().await;
    let named: Vec<_> = tenant_requests(&recorder).iter().map(tenant_of).collect();
    let overflow = AttributeValue::Placeholder(TenantPlaceholder::Overflow);
    let d1 = (AttributeValue::Tenant("p1"), AttributeValue::Tenant("d1"));
    assert_eq!(named, [d1, (overflow, overflow), d1]);
    let overflows = recorder.of(Instrument::Counter(Counter::TenantOverflow));
    assert_eq!(overflows.len(), 1, "{overflows:?}");
}
