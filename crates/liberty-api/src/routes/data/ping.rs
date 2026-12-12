//! `GET /v{v}/data/ping/{dataset}` and `GET /v{v}/ping`: reachability.
//! Studio reads only the `X-Sanity-Shard` header of the data ping, for
//! telemetry.

use std::sync::Arc;

use axum::routing::{MethodRouter, get};
use http::HeaderName;

use crate::extract::{ApiVersion, DatasetName, ProjectHost};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The shard header Studio reads.
const SHARD: HeaderName = HeaderName::from_static("x-sanity-shard");

/// The shard name Liberty reports: it has one.
const SHARD_NAME: &str = "liberty";

/// The dataset ping.
pub(super) const DATA_PING: EndpointSpec = EndpointSpec::route(
    "/{version}/data/ping/{dataset}",
    Scope::Dataset,
    AuthNeed::Public,
    data_ping,
);

/// The API ping.
pub(super) const PING: EndpointSpec =
    EndpointSpec::route("/{version}/ping", Scope::Versioned, AuthNeed::Public, ping);

/// The extractors check the scope (host, version, dataset name).
fn data_ping() -> MethodRouter<Arc<AppState>> {
    get(|_: ProjectHost, _: ApiVersion, _: DatasetName| async { [(SHARD, SHARD_NAME)] })
}

fn ping() -> MethodRouter<Arc<AppState>> {
    get(|_: ApiVersion| async {})
}
