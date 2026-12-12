//! `POST /v{v}/data/mutate/{dataset}`, also
//! addressed as `/v{v}/projects/{project}/datasets/{dataset}/mutate`.
//! Human review: admission.
//!
//! Flow: [`Admitted`] (the shared write gate, URL parameters and a commit
//! permit: `routes::data::commit`) → the body (charged to the request's body
//! memory, within `RequestLimits::mutate_body_bytes`) → the dataset (404,
//! under a store slot) → `Store::commit` → `{transactionId, results}`.
//! Everything before the body is a parts extractor or runs on the parts,
//! so an anonymous or shed request never makes the server buffer its body.
//!
//! A commit writes on the store's own commit pool, sized like the node's
//! commit permits, so it holds a store slot (a read-pool connection) only
//! to resolve the dataset and, when a mutation selects by query, for the
//! commit (its selection reads a read-pool snapshot): commits waiting on
//! a lock never starve reads.
//!
//! `visibility` (`sync`, `async`, `deferred`) answers when the commit
//! returns: the documents are queryable then, and sequencing orders only
//! the log (decision `2026-12-05-mutate-endpoint-params-and-visibility`).

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, post};

use super::request::{MutateQuery, commit_request};
use super::response::committed;
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{BodyBytes, HostCaller, ProjectCaller, ProjectCallerSource};
use crate::framework::{AuthNeed, BodyLimit, EndpointSpec, ResolvedCommitAccess, Scope};
use crate::routes::data::commit::{Admitted, WriteEndpoint, commit_error};
use crate::state::AppState;
use crate::telemetry;

/// The mutate endpoint.
pub(crate) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/mutate/{dataset}",
    Scope::Dataset,
    AuthNeed::Write,
    route::<HostCaller>,
)
.fallback_501()
.with_body(BodyLimit::Mutation)
.compressed();

/// The same endpoint for a `dataset` resource addressed by path
/// (`client.mutate` with `~experimental_resource: {type: 'dataset'}`).
pub(crate) const PROJECT_PATH_ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/projects/{project}/datasets/{dataset}/mutate",
    Scope::Versioned,
    AuthNeed::Write,
    route::<ProjectCaller>,
)
.fallback_501()
.with_body(BodyLimit::Mutation)
.compressed();

/// Only `POST`: every other method answers the shared 501, as before the
/// endpoint was served. `C` finds the caller by the host or the path.
fn route<C: ProjectCallerSource>() -> MethodRouter<Arc<AppState>> {
    post(mutate::<C>)
}

async fn mutate<C>(
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    admitted: Admitted<C, MutateQuery>,
    BodyBytes(body): BodyBytes,
) -> Result<Response, ApiError>
where
    C: ProjectCallerSource,
{
    let Admitted {
        scope,
        identity,
        author,
        version,
        params: MutateQuery(params),
        permit,
        ..
    } = admitted;
    let limits = state.store.write_limits();
    let mut request = commit_request(
        body,
        &params,
        author,
        version,
        limits,
        state.query_limits.memory,
    )
    .await?;
    let (dataset, access) = {
        let _slot = StoreSlot::take(&budget).await?;
        let dataset = state.store.dataset(&scope).await?;
        let access = ResolvedCommitAccess::resolve(&state.grants, &dataset, &identity).await?;
        (dataset, access)
    };
    let selection_access = access.selection_access.clone();
    request.write_grants = access.write_grants;
    request.selection_access = access.selection_access;
    // A selection reads a read-pool snapshot for the commit.
    let selection_slot = if request.body.selects_by_query() {
        Some(StoreSlot::take(&budget).await?)
    } else {
        None
    };
    let txn = request.txn.clone();
    let recorder = state.telemetry.recorder();
    let outcome = telemetry::timed_commit(recorder, state.store.commit(&dataset, request))
        .await
        .map_err(|error| {
            let timeout = state.limits.request_timeout;
            commit_error(error, WriteEndpoint::Mutate, Some(&txn), timeout)
        })?;
    // The limits count commits, not response writing.
    drop((permit, selection_slot));
    committed(outcome.receipt(), &params, &selection_access).map(telemetry::proven_by_commit)
}
