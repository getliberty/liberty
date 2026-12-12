//! The tenant rule over every registered route: an anonymous caller who
//! names datasets that do not exist, or one it may not read, admits no
//! pair on any route, whatever the route answers (plan
//! 2026-12-04-observability §3; human review: tenant cardinality).

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use http::{Request, StatusCode, uri::Scheme};
use liberty_auth::NoTokens;
use liberty_core::telemetry::{AttributeKey, Counter, Histogram};
use liberty_core::{AclMode, DatasetScope, Limits};
use liberty_store::{NewProject, Store, StoreOptions};
use liberty_testkit::TEST_LIMITS;
use liberty_wire::hosts::LOCAL_API_SUFFIX;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt as _;

use crate::admission::peer::Peer;
use crate::routes::{registered, router};
use crate::serve::transport::ConnectionScheme;
use crate::state::AppState;
use crate::telemetry::{Attribute, AttributeValue, Recorder, Telemetry};

/// The (project, dataset) values of every `liberty.tenant.requests`.
#[derive(Debug, Default)]
struct Tenants(Mutex<Vec<[AttributeValue; 2]>>);

impl Recorder for Tenants {
    fn add(&self, counter: Counter, _: u64, attributes: &[Attribute]) {
        if counter != Counter::TenantRequests {
            return;
        }
        let of = |key| {
            attributes
                .iter()
                .find(|attribute| attribute.key == key)
                .map(|attribute| attribute.value)
                .unwrap()
        };
        let pair = [
            of(AttributeKey::LibertyProject),
            of(AttributeKey::LibertyDataset),
        ];
        self.0.lock().unwrap().push(pair);
    }

    fn record(&self, _: Histogram, _: f64, _: &[Attribute]) {}
}

/// A migrated store with project `p1`, its public dataset `d1` and its
/// private dataset `secret`.
async fn store(pool: PgPoolOptions, connect: &PgConnectOptions) -> Store {
    let store =
        Store::from_pool(pool.connect_lazy_with(connect.clone()), StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    let catalog = store.catalog();
    let project = NewProject::in_default_organization("p1".parse().unwrap(), "P1".to_owned());
    catalog.upsert_project(&project).await.unwrap();
    for (dataset, acl) in [("d1", AclMode::Public), ("secret", AclMode::Private)] {
        let scope = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: dataset.parse().unwrap(),
        };
        catalog
            .create_dataset(&scope, acl, None, "admin")
            .await
            .unwrap();
    }
    store
}

/// `template` with every segment filled: `project` and `dataset` where it
/// names them, a plausible value elsewhere.
fn path(template: &str, project: &str, dataset: &str) -> String {
    let filled: Vec<&str> = template
        .split('/')
        .map(|segment| match segment {
            "{version}" => "v2025-02-19",
            "{project}" => project,
            "{dataset}" => dataset,
            "{*file}" => "a-1x1.png",
            other if other.starts_with('{') => "a",
            other => other,
        })
        .collect();
    format!("{}?query=*", filled.join("/"))
}

/// Sends `method path` to `app` anonymously on `host`, as `serve` would.
async fn send(app: &axum::Router, method: &str, host: &str, path: &str) -> StatusCode {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", host)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"query":"*"}"#))
        .unwrap();
    let extensions = request.extensions_mut();
    extensions.insert(Peer::of(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    extensions.insert(ConnectionScheme(Scheme::HTTP));
    app.clone().oneshot(request).await.unwrap().status()
}

#[sqlx::test]
async fn no_route_admits_an_unproven_pair(pool: PgPoolOptions, connect: PgConnectOptions) {
    let tenants = Arc::new(Tenants::default());
    let telemetry = Telemetry::new(tenants.clone(), Limits::DEFAULT.telemetry);
    let state = AppState::builder(store(pool, &connect).await, Arc::new(NoTokens))
        .limits(TEST_LIMITS)
        .telemetry(telemetry)
        .build()
        .unwrap();
    let app = router(state);
    for (_, spec) in registered() {
        for (project, dataset) in [("p1", "guess"), ("guess", "guess"), ("p1", "secret")] {
            let path = path(spec.path, project, dataset);
            for host in [&format!("{project}.localhost"), LOCAL_API_SUFFIX] {
                for method in ["GET", "POST"] {
                    send(&app, method, host, &path).await;
                }
            }
        }
    }
    let sprayed = std::mem::take(&mut *tenants.0.lock().unwrap());
    assert!(sprayed.len() >= registered().count(), "{}", sprayed.len());
    for pair in &sprayed {
        assert!(
            !matches!(
                pair,
                [AttributeValue::Tenant(_), _] | [_, AttributeValue::Tenant(_)]
            ),
            "an unproven pair was admitted: {pair:?}"
        );
    }

    // A read the caller may make proves its pair (the test can fail).
    let query = "/v2025-02-19/data/query/d1?query=*";
    assert_eq!(
        send(&app, "GET", "p1.localhost", query).await,
        StatusCode::OK
    );
    let proven = tenants.0.lock().unwrap().clone();
    let d1 = [AttributeValue::Tenant("p1"), AttributeValue::Tenant("d1")];
    assert_eq!(proven, [d1]);
}
