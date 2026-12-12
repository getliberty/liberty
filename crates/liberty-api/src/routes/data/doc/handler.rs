//! HTTP adapter for `GET /v{v}/data/doc/{dataset}/{ids}`.

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use liberty_core::{DatasetScope, Policy};
use liberty_wire::{AllVersionsParam, DocParams};

use crate::admission::RequestBudget;
use crate::error::ApiError;
use crate::extract::{
    ApiVersion, DatasetName, ProjectHost, RawIds, RawQuery, RequestIdentity, ids,
};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::routes::data::engine::whole_json_response;
use crate::state::AppState;

/// The doc endpoint.
pub(crate) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/doc/{dataset}/{ids}",
    Scope::Dataset,
    AuthNeed::ReadAccess,
    route,
)
.compressed();

fn route() -> MethodRouter<Arc<AppState>> {
    get(doc)
}

#[expect(
    clippy::too_many_arguments,
    reason = "axum handlers take one argument per extractor"
)]
async fn doc(
    State(state): State<Arc<AppState>>,
    RequestIdentity(identity): RequestIdentity,
    budget: RequestBudget,
    ProjectHost(project): ProjectHost,
    ApiVersion(version): ApiVersion,
    DatasetName(dataset): DatasetName,
    RawQuery(pairs): RawQuery,
    RawIds(raw_ids): RawIds,
) -> Result<Response, ApiError> {
    let versions = if Policy::ReleaseVersions.applies(version) {
        AllVersionsParam::Known
    } else {
        AllVersionsParam::Unknown
    };
    let params = DocParams::parse(&pairs, versions)?;
    let requested = ids(&raw_ids, state.request_limits.max_doc_ids)?;
    let scope = DatasetScope { project, dataset };
    let (held, proof) = super::read::fetch(
        &state.grants,
        &scope,
        &identity,
        requested,
        &params,
        &budget,
    )
    .await?;
    Ok(proof.mark(whole_json_response(held, budget.started, &state.limits)))
}
