//! `GET /v{v}/data/history/{dataset}/transactions[/{ids}]`: the sequenced transactions, streamed as NDJSON (`ndjson`).
//! `excludeContent=true` is required (403 otherwise, as D:history says).
//! `fromTransaction`/`toTransaction` take a transaction or revision id (a
//! `_rev` is the id of the transaction that wrote it) and are inclusive.

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use liberty_core::{DocumentId, TransactionId};
use liberty_store::{DatasetHandle, Seq, TransactionsRequest};
use liberty_wire::TransactionsParams;

use super::ndjson;
use super::request::{HistoryRequest, document_ids};
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{RawIds, RawQuery};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// Every transaction of the dataset.
pub(super) const ALL: EndpointSpec = EndpointSpec::route(
    "/{version}/data/history/{dataset}/transactions",
    Scope::Dataset,
    AuthNeed::History,
    all_route,
);

/// The transactions that wrote one of the ids.
pub(super) const BY_IDS: EndpointSpec = EndpointSpec::route(
    "/{version}/data/history/{dataset}/transactions/{ids}",
    Scope::Dataset,
    AuthNeed::History,
    by_ids_route,
);

fn all_route() -> MethodRouter<Arc<AppState>> {
    get(all)
}

fn by_ids_route() -> MethodRouter<Arc<AppState>> {
    get(by_ids)
}

async fn all(
    State(state): State<Arc<AppState>>,
    history: HistoryRequest,
    RawQuery(pairs): RawQuery,
) -> Result<Response, ApiError> {
    let (caller, slot) = history.caller(&state).await?;
    let request = request(&state, &caller.ds, &pairs, None).await?;
    drop(slot);
    let pages = state
        .store
        .history_transactions(&caller.ds, caller.access, request);
    Ok(ndjson::response(pages, history.budget))
}

async fn by_ids(
    State(state): State<Arc<AppState>>,
    history: HistoryRequest,
    RawQuery(pairs): RawQuery,
    RawIds(raw): RawIds,
) -> Result<Response, ApiError> {
    let (caller, slot) = history.caller(&state).await?;
    let ids = document_ids(&raw, state.request_limits.max_doc_ids)?;
    let request = request(&state, &caller.ds, &pairs, Some(ids)).await?;
    drop(slot);
    let pages = state
        .store
        .history_transactions(&caller.ds, caller.access, request);
    Ok(ndjson::response(pages, history.budget))
}

/// The store request of the parameters `pairs` (and `ids`), for a caller
/// already allowed to ask: `excludeContent=true` is required, `limit` is
/// capped by the request limits (and is that cap when absent).
async fn request(
    state: &AppState,
    ds: &DatasetHandle,
    pairs: &[(String, String)],
    ids: Option<Vec<DocumentId>>,
) -> Result<TransactionsRequest, ApiError> {
    let params = TransactionsParams::parse(pairs)?;
    if !params.exclude_content {
        return Err(ApiError::ContentNotExcluded);
    }
    let max = state.request_limits.max_history_transactions;
    Ok(TransactionsRequest {
        ids,
        identified_only: params.identified_only,
        authors: params.authors,
        from: position(state, ds, params.from_transaction, "fromTransaction").await?,
        to: position(state, ds, params.to_transaction, "toTransaction").await?,
        from_time: params.from_time,
        to_time: params.to_time,
        reverse: params.reverse,
        limit: Some(params.limit.map_or(max, |limit| limit.min(max))),
        mutations: !params.exclude_mutations,
    })
}

/// The log position of a bound's transaction; one the log does not hold
/// (unknown, or not sequenced yet) is 400.
async fn position(
    state: &AppState,
    ds: &DatasetHandle,
    txn: Option<TransactionId>,
    name: &str,
) -> Result<Option<Seq>, ApiError> {
    let Some(txn) = txn else {
        return Ok(None);
    };
    match state.store.seq_of(ds, &txn).await? {
        Some(seq) => Ok(Some(seq)),
        None => Err(ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: format!("{name}: transaction \"{txn}\" not found"),
        }),
    }
}
