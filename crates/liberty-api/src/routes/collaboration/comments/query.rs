//! `GET|POST /v{v}/collaboration/comments/query`: GROQ queries against the
//! organization's collaboration store, reusing `routes::data::engine` and
//! strictly filtered by the caller's multi-tenant [`ReadAccess`].
//!
//! Pure read path: when no collaboration store row exists yet for the
//! organization, evaluates against an empty [`MemorySource`] without writing.

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use liberty_core::Perspective;
use liberty_groq::{EvalContext, MemorySource, Mode};
use liberty_store::{CollaborationStoreHandle, ReadAccess, ScanExplain};
use liberty_wire::{Explain, QueryParams, QueryRequest, QueryResponse};

use super::super::request::CollaborationHead;
use super::super::scope::CollaborationContext;
use crate::admission::RequestBudget;
use crate::admission::result_memory::HeldJson;
use crate::error::ApiError;
use crate::extract::{JsonBody, RequestIdentity};
use crate::framework::compiled_queries_for;
use crate::routes::data::engine::{Compile, Documents, evaluate, format_explain, query_response};
use crate::routes::data::explain_gate::allow_explain;
use crate::routes::data::query::{QueryInput, eval_context};
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    get(query_get).post(query_post)
}

async fn query_get(
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    head: CollaborationHead,
) -> Result<Response, ApiError> {
    let (_, ctx, remaining) = head.resolve_read(&state, identity).await?;
    let input = QueryInput::from_url(QueryParams::parse(&remaining)?)?;
    run(&state, ctx, head.budget, head.version, input).await
}

async fn query_post(
    State(state): State<Arc<AppState>>,
    identity: RequestIdentity,
    head: CollaborationHead,
    JsonBody(body): JsonBody<QueryRequest>,
) -> Result<Response, ApiError> {
    let (_, ctx, remaining) = head.resolve_read(&state, identity).await?;
    let input = QueryInput::from_body(QueryParams::parse(&remaining)?, body);
    run(&state, ctx, head.budget, head.version, input).await
}

async fn run(
    state: &AppState,
    ctx: CollaborationContext,
    budget: RequestBudget,
    version: liberty_core::ApiVersion,
    input: QueryInput,
) -> Result<Response, ApiError> {
    let explain = allow_explain(input.explain, &ctx.identity);
    let access = ctx.collaboration_read_access()?;
    // Comments have no drafts or versions.
    let context = eval_context(
        ctx.scope(),
        &ctx.identity,
        input.params,
        &Perspective::Raw,
        state.query_limits,
    )?;
    let (result, explain_scans) = if let Some(handle) = ctx.store_handle.clone() {
        eval_pg(
            state,
            &ctx,
            &budget,
            version,
            &input.query,
            handle,
            access,
            explain,
            context,
        )
        .await?
    } else {
        let empty = Documents {
            open: std::future::ready(Ok(MemorySource::default())),
            exists: std::future::ready(Ok(())),
        };
        let ev = evaluate(
            &budget,
            compile(state, &ctx, (&input.query, version), &access),
            empty,
            context,
        )
        .await?;
        (ev.result, ev.explain)
    };
    finish_response(
        state,
        &budget,
        input.query,
        input.return_query,
        input.explain,
        explain,
        result,
        &explain_scans,
    )
}

/// `query` in the API version's dialect, through the server's compiled
/// queries kept for the comment resource's project, or none for a caller
/// whose `access` reads nothing (`compiled_queries_for`, as `/data/query`).
fn compile<'a>(
    state: &'a AppState,
    ctx: &'a CollaborationContext,
    (query, version): (&'a str, liberty_core::ApiVersion),
    access: &ReadAccess,
) -> Compile<'a> {
    Compile {
        cache: compiled_queries_for(access, &state.compiled_queries),
        project: &ctx.scope().project,
        text: query,
        mode: Mode::Normal,
        api: version,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "bridges query inputs into Documents::open without extra wrapper structs"
)]
async fn eval_pg(
    state: &AppState,
    ctx: &CollaborationContext,
    budget: &RequestBudget,
    version: liberty_core::ApiVersion,
    query: &str,
    handle: CollaborationStoreHandle,
    access: ReadAccess,
    explain: Option<Explain>,
    context: EvalContext,
) -> Result<(HeldJson, Vec<ScanExplain>), ApiError> {
    let project = ctx.scope().project.clone();
    let perspective = Perspective::Raw;
    let memory = state.query_limits.memory;
    let compiled = compile(state, ctx, (query, version), &access);
    let documents = Documents {
        open: async {
            let source = state
                .store
                .open_collaboration_source(&handle, project, &perspective, memory, access)
                .await?;
            Ok(match explain {
                Some(_) => source.explaining(),
                None => source,
            })
        },
        exists: async { Ok(()) },
    };
    let ev = evaluate(budget, compiled, documents, context).await?;
    Ok((ev.result, ev.explain))
}

#[expect(
    clippy::too_many_arguments,
    reason = "formats QueryResponse envelope from evaluated result and explain lines"
)]
fn finish_response(
    state: &AppState,
    budget: &RequestBudget,
    query: String,
    return_query: bool,
    requested_explain: Option<Explain>,
    allowed_explain: Option<Explain>,
    result: HeldJson,
    explain_scans: &[ScanExplain],
) -> Result<Response, ApiError> {
    let explain_out = allowed_explain.map(|_| format_explain(explain_scans));
    let envelope = QueryResponse {
        ms: budget.elapsed_ms(),
        query: return_query.then_some(query),
        result: (),
        result_source_map: None,
        sync_tags: Some(Vec::new()),
        explain: explain_out,
    };
    let result = match requested_explain {
        Some(Explain::Only) => None,
        Some(Explain::WithResult) | None => Some(result),
    };
    query_response(envelope, result, None, budget.started, &state.limits)
}
