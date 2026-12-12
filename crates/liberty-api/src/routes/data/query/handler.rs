//! `GET|POST /v{v}/data/query/{dataset}`, also
//! addressed as `/v{v}/projects/{project}/datasets/{dataset}/query`.
//!
//! Flow: identity (malformed or unknown credentials fail first) →
//! parameters → perspective (version-gated) → query slot → compile in
//! `spawn_blocking` → for a query that reads documents, the source's
//! snapshot on one pooled connection, with the dataset (404) and its ACL
//! mode read in it; for any other (or one that fails to compile), only the
//! dataset's existence (404) → evaluation in `spawn_blocking` →
//! `{ms, query?, result, syncTags, explain?}`.

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use http::Method;
use liberty_core::DatasetScope;
use liberty_wire::{QueryParams, QueryRequest, QueryResponse};

use super::cache_headers::{
    EdgeCacheHeaders, EdgeCacheInput, RequestCacheability, edge_cache_headers,
};
use super::execute::Answer;
use super::{DatasetQuery, QueryInput, sync_tags};
use crate::admission::RequestBudget;
use crate::error::ApiError;
use crate::extract::{
    ApiVersion, DatasetName, HostCaller, JsonBody, ProjectCaller, RawQuery, RequestIdentity,
    from_parts_extractor, perspective,
};
use crate::framework::{AuthNeed, BodyLimit, EndpointSpec, Scope};
use crate::routes::data::engine::{format_explain, query_response};
use crate::state::AppState;
use crate::telemetry::{RecordedSteps, record_evaluation};

/// The query endpoint.
pub(crate) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/query/{dataset}",
    Scope::Dataset,
    AuthNeed::ReadAccess,
    route,
)
.with_body(BodyLimit::Query)
.compressed();

/// The same endpoint for a `dataset` resource addressed by path
/// (`client.fetch` with `~experimental_resource: {type: 'dataset'}`;
/// `@sanity/client` `test/client/config.test.ts` "fetch: dataset"):
/// `/projects/{project}/datasets/{dataset}/query`, on any host.
pub(crate) const PROJECT_PATH_ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/projects/{project}/datasets/{dataset}/query",
    Scope::Versioned,
    AuthNeed::ReadAccess,
    project_path_route,
)
.fallback_501()
.with_body(BodyLimit::Query)
.compressed();

fn route() -> MethodRouter<Arc<AppState>> {
    get(query_get::<HostCaller>).post(query_post::<HostCaller>)
}

fn project_path_route() -> MethodRouter<Arc<AppState>> {
    get(query_get::<ProjectCaller>).post(query_post::<ProjectCaller>)
}

/// Sync request-head fields shared by `GET` and `POST` query handlers.
struct QueryHead {
    budget: RequestBudget,
    version: ApiVersion,
    dataset: DatasetName,
    pairs: Vec<(String, String)>,
    method: Method,
    cacheability: RequestCacheability,
}

from_parts_extractor!(QueryHead, |parts| {
    let budget = RequestBudget::from_parts(parts)?;
    let version = ApiVersion::from_parts(parts)?;
    let dataset = DatasetName::from_parts(parts)?;
    let RawQuery(pairs) = RawQuery::from_parts(parts);
    let cacheability = RequestCacheability::from_headers(&parts.headers);
    Ok(Self {
        budget,
        version,
        dataset,
        pairs,
        method: parts.method.clone(),
        cacheability,
    })
});

async fn query_get<C: Into<ProjectCaller>>(
    State(state): State<Arc<AppState>>,
    caller: C,
    head: QueryHead,
) -> Result<Response, ApiError> {
    let input = QueryInput::from_url(QueryParams::parse(&head.pairs)?)?;
    run(state, caller.into(), head, input).await
}

async fn query_post<C: Into<ProjectCaller>>(
    State(state): State<Arc<AppState>>,
    caller: C,
    head: QueryHead,
    JsonBody(body): JsonBody<QueryRequest>,
) -> Result<Response, ApiError> {
    let input = QueryInput::from_body(QueryParams::parse(&head.pairs)?, body);
    run(state, caller.into(), head, input).await
}

async fn run(
    state: Arc<AppState>,
    caller: ProjectCaller,
    head: QueryHead,
    input: QueryInput,
) -> Result<Response, ApiError> {
    let ProjectCaller {
        project,
        identity: RequestIdentity(identity),
    } = caller;
    let version = head.version.0;
    let scope = DatasetScope {
        project,
        dataset: head.dataset.0,
    };
    let request = head.cacheability.with_identity(&identity);
    let perspective = perspective::resolve(input.perspective.as_deref(), version)?;
    let query = DatasetQuery {
        text: &input.query,
        params: input.params,
        version,
        perspective: &perspective,
        explain: input.explain,
        source_map: input.result_source_map,
    };
    let answer = query
        .execute(
            &state.grants,
            &scope,
            &identity,
            &head.budget,
            state.query_limits,
            &state.compiled_queries,
        )
        .await?;
    let tags = sync_tags::for_answer(version, &scope, &perspective);
    let cache = edge_cache_headers(&EdgeCacheInput {
        method: &head.method,
        request,
        acl_mode: answer.acl_mode,
        perspective: &perspective,
        cache_mode: input.cache_mode,
        explain_requested: input.explain.is_some(),
        sync_tags: tags.as_deref(),
    });
    build_response(
        &state,
        &head.budget,
        answer,
        input.return_query.then_some(input.query),
        tags,
        cache,
    )
}

fn build_response(
    state: &AppState,
    budget: &RequestBudget,
    answer: Answer,
    query: Option<String>,
    tags: Option<Vec<String>>,
    cache: EdgeCacheHeaders,
) -> Result<Response, ApiError> {
    let evaluated = answer.evaluated;
    record_evaluation(
        state.telemetry.recorder(),
        evaluated.report,
        &evaluated.scans,
    );
    let steps = evaluated.report.steps;
    let envelope = QueryResponse {
        ms: budget.elapsed_ms(),
        query,
        result: (),
        result_source_map: None,
        sync_tags: tags,
        explain: answer.explain.then(|| format_explain(&evaluated.explain)),
    };
    let result = answer.include_result.then_some(evaluated.result);
    let mut response = query_response(
        envelope,
        result,
        evaluated.result_source_map,
        budget.started,
        &state.limits,
    )?;
    cache.apply(response.headers_mut());
    response.extensions_mut().insert(RecordedSteps(steps));
    Ok(answer.proof.mark(response))
}
