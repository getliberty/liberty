//! GraphQL execution handlers (`POST|GET|HEAD /v{version}/graphql/{dataset}/{tag}`):
//! compiles one GraphQL operation into at most one parameterized GROQ query and
//! runs it over the exact same dataset read path and M5 read grants as `/data/query`.

use std::sync::Arc;

use axum::extract::{FromRequestParts, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, post};
use http::StatusCode;
use http::request::Parts;
use liberty_auth::AuthError;
use liberty_core::{
    AclMode, ApiVersion as CoreApiVersion, DatasetScope, Permission, Perspective,
    insufficient_permissions,
};
use liberty_graphql::{CompileError, CompiledQuery};
use liberty_wire::manage::graphql::GraphqlResponse;

use super::apis::generation_headers;
use super::cache::CompileInput;
use super::request::{RawInput, graphql_bad_request};
use super::response::{encode_groq_response, response_too_large, shape_introspection_and_respond};
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{
    ApiVersion, BodyBytes, DatasetName, GraphqlTag, HostCaller, ProjectCaller, RawQuery,
    RequestIdentity, perspective,
};
use crate::framework::{GrantLookup, ResolvedReadAccess};
use crate::routes::data::engine::{EncodedEval, whole_json_response};
use crate::routes::data::query::{DatasetQuery, QueryEnv};
use crate::state::AppState;
use crate::telemetry::{RecordedSteps, record_evaluation};

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    post(execute_post).get(execute_get).head(head_api)
}

struct GraphqlTarget {
    identity: RequestIdentity,
    version: ApiVersion,
    scope: DatasetScope,
    tag: liberty_core::GraphqlTag,
}

impl FromRequestParts<Arc<AppState>> for GraphqlTarget {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let ProjectCaller { project, identity } =
            HostCaller::from_request_parts(parts, state).await?.into();
        let version = ApiVersion::from_request_parts(parts, state).await?;
        let DatasetName(dataset) = DatasetName::from_request_parts(parts, state).await?;
        let GraphqlTag(tag) = GraphqlTag::from_request_parts(parts, state).await?;
        Ok(Self {
            identity,
            version,
            scope: DatasetScope { project, dataset },
            tag,
        })
    }
}

struct RequestContext {
    state: Arc<AppState>,
    budget: RequestBudget,
    target: GraphqlTarget,
}

async fn head_api(
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    target: GraphqlTarget,
) -> Result<Response, ApiError> {
    let deployed = load_authorized_api(&state, &target).await?;
    let headers = generation_headers(&deployed.api.generation, deployed.api.playground_enabled)?;
    Ok((StatusCode::OK, headers).into_response())
}

async fn execute_post(
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    target: GraphqlTarget,
    RawQuery(pairs): RawQuery,
    BodyBytes(body): BodyBytes,
) -> Result<Response, ApiError> {
    let (perspective, raw_input) = RawInput::from_post(&pairs, body)?;
    let ctx = RequestContext {
        state,
        budget,
        target,
    };
    run(ctx, perspective, raw_input).await
}

async fn execute_get(
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    target: GraphqlTarget,
    RawQuery(pairs): RawQuery,
) -> Result<Response, ApiError> {
    let (perspective, raw_input) = RawInput::from_get(&pairs)?;
    let ctx = RequestContext {
        state,
        budget,
        target,
    };
    run(ctx, perspective, raw_input).await
}

async fn run(
    ctx: RequestContext,
    perspective_param: Option<String>,
    raw_input: RawInput,
) -> Result<Response, ApiError> {
    let perspective = perspective::resolve(perspective_param.as_deref(), ctx.target.version.0)?;
    let deployed = load_deployed_api(&ctx).await?;
    let input = match raw_input.decode() {
        Ok(input) => input,
        Err(resp) => return Ok(resp),
    };
    let max_bytes = ctx.state.graphql_limits.max_query_bytes;
    if input.query.len() > max_bytes {
        return map_compile_error(CompileError::QueryTooLarge {
            bytes: input.query.len(),
            max: max_bytes,
        });
    }
    let schema = ctx
        .state
        .graphql_cache
        .get_or_build(
            &ctx.budget,
            &ctx.target.scope,
            &ctx.target.tag,
            deployed.spec.get(),
            ctx.state.graphql_limits,
        )
        .await?;
    let compiled = match ctx
        .state
        .graphql_cache
        .compile_operation(
            &ctx.budget,
            CompileInput {
                scope: ctx.target.scope.clone(),
                tag: ctx.target.tag.clone(),
                schema,
                query: input.query,
                operation_name: input.operation_name,
                variables: input.variables,
                limits: ctx.state.graphql_limits,
            },
        )
        .await?
    {
        Ok(compiled) => compiled,
        Err(err) => return map_compile_error(err),
    };
    eval_and_respond(&ctx, compiled, &perspective).await
}

/// Evaluates any compiled GROQ and shapes+serializes the GraphQL response in
/// one `QuerySlot` pass (zero JSON round-trip), or serializes introspection-only
/// operations directly.
async fn eval_and_respond(
    ctx: &RequestContext,
    compiled: CompiledQuery,
    perspective: &Perspective,
) -> Result<Response, ApiError> {
    let output_limit = ctx.state.query_limits.memory.output;
    let Some(groq_src) = compiled.groq().map(str::to_owned) else {
        return shape_introspection_and_respond(
            &ctx.budget,
            &ctx.state.limits,
            output_limit,
            compiled,
        )
        .await;
    };
    let query = DatasetQuery {
        text: &groq_src,
        params: compiled.groq_params(),
        // The compiler always emits modern GROQ, regardless of the URL version.
        version: CoreApiVersion::Experimental,
        perspective,
        explain: None,
        source_map: None,
    };
    let env = QueryEnv {
        grants: &ctx.state.grants,
        scope: &ctx.target.scope,
        identity: &ctx.target.identity.0,
        budget: &ctx.budget,
        limits: ctx.state.query_limits,
        queries: &ctx.state.compiled_queries,
    };
    let encoded = query
        .execute_encoded(env, move |value, slot_limit, _deadline| {
            encode_groq_response(&compiled, Some(value), slot_limit.min(output_limit))
        })
        .await?;
    let (mut response, steps) = match encoded {
        EncodedEval::Held(evaluated) => {
            record_evaluation(
                ctx.state.telemetry.recorder(),
                evaluated.report,
                &evaluated.scans,
            );
            (
                whole_json_response(evaluated.result, ctx.budget.started, &ctx.state.limits),
                evaluated.report.steps,
            )
        }
        EncodedEval::TooLarge { report, scans } => {
            record_evaluation(ctx.state.telemetry.recorder(), report, &scans);
            (response_too_large(), report.steps)
        }
    };
    response.extensions_mut().insert(RecordedSteps(steps));
    Ok(response)
}

/// Checks dataset existence & private-dataset read access (including custom
/// role grants) before loading the deployed GraphQL API so anonymous callers,
/// strangers, and zero-read custom roles cannot probe or introspect private
/// datasets.
async fn load_deployed_api(
    ctx: &RequestContext,
) -> Result<liberty_store::DeployedGraphqlApi, ApiError> {
    let _store = StoreSlot::take(&ctx.budget).await?;
    load_authorized_api(&ctx.state, &ctx.target).await
}

async fn load_authorized_api(
    state: &AppState,
    target: &GraphqlTarget,
) -> Result<liberty_store::DeployedGraphqlApi, ApiError> {
    let dataset = state.store.dataset(&target.scope).await?;
    if dataset.acl_mode != AclMode::Public {
        if !target.identity.0.holds_role() {
            return Err(AuthError::SessionNotFound.into());
        }
        let resolved = ResolvedReadAccess::resolve(
            GrantLookup::Reserved(&state.grants),
            &target.scope,
            &target.identity.0,
        )
        .await?;
        if resolved.for_acl(dataset.acl_mode).allows_nothing() {
            return Err(ApiError::PermissionDenied(insufficient_permissions(
                Permission::Read,
            )));
        }
    }
    Ok(state
        .store
        .catalog()
        .graphql_api(&target.scope, &target.tag)
        .await?)
}

fn map_compile_error(error: CompileError) -> Result<Response, ApiError> {
    match error {
        CompileError::InvalidResultShape { problem } => Err(ApiError::internal(format!(
            "GraphQL result shape mismatch: {problem}"
        ))),
        CompileError::Validation { problems } => {
            Ok(graphql_bad_request(GraphqlResponse::errors(problems)))
        }
        other => Ok(graphql_bad_request(GraphqlResponse::error(
            other.to_string(),
        ))),
    }
}
