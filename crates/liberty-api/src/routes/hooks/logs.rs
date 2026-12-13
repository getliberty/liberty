//! `GET /v{v}/hooks/projects/{project}/{hook}/messages`,
//! `…/{hook}/attempts`, `…/{hook}/messages/{message}/attempts` and
//! `…/attempts/{attempt}`: a hook's delivery log (`hook.messages`,
//! `hook.attempts`, `hook.attempt`) in the webhooks API's shapes
//! (`liberty_wire::manage::hooks`), as `sanity hooks logs` and
//! `hooks attempt` read it.

use std::marker::PhantomData;
use std::sync::Arc;

use axum::routing::{MethodRouter, get};
use axum::{Extension, Json};
use liberty_manage::hooks::{
    Attempt, AttemptState, Attempts, DeliveryAttempt as Recorded, Message, Messages,
};
use liberty_wire::manage::hooks::{AttemptStateQuery, DeliveryAttempt, HookMessage, LogQuery};

use super::handlers::HookPath;
use crate::error::ApiError;
use crate::extract::from_parts_extractor;
use crate::extract::{ApiVersion, ProjectPath, RawQuery, param};
use crate::framework::ManagementCall;
use crate::state::AppState;

pub(super) fn messages_route() -> MethodRouter<Arc<AppState>> {
    get(messages)
}

pub(super) fn attempts_route() -> MethodRouter<Arc<AppState>> {
    get(attempts)
}

pub(super) fn message_attempts_route() -> MethodRouter<Arc<AppState>> {
    get(message_attempts)
}

pub(super) fn attempt_route() -> MethodRouter<Arc<AppState>> {
    get(attempt)
}

async fn messages(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    HookPath(hook): HookPath,
    RawQuery(pairs): RawQuery,
) -> Result<Json<Vec<HookMessage>>, ApiError> {
    let query = LogQuery::parse(pairs)?;
    let input = Messages {
        project,
        hook,
        offset: query.offset,
        limit: query.limit,
    };
    let found = call.run(input).await?;
    Ok(Json(found.into_iter().map(message).collect()))
}

async fn attempts(
    version: ApiVersion,
    call: Extension<ManagementCall>,
    project: ProjectPath,
    hook: HookPath,
    query: RawQuery,
) -> Result<Json<Vec<DeliveryAttempt>>, ApiError> {
    list_attempts(version, call, project, hook, query, None).await
}

async fn message_attempts(
    version: ApiVersion,
    call: Extension<ManagementCall>,
    project: ProjectPath,
    hook: HookPath,
    query: RawQuery,
    IdPath(message, _): MessagePath,
) -> Result<Json<Vec<DeliveryAttempt>>, ApiError> {
    list_attempts(version, call, project, hook, query, Some(message)).await
}

async fn list_attempts(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    HookPath(hook): HookPath,
    RawQuery(pairs): RawQuery,
    message: Option<String>,
) -> Result<Json<Vec<DeliveryAttempt>>, ApiError> {
    let query = LogQuery::parse(pairs)?;
    let input = Attempts {
        project,
        hook,
        message,
        state: query.state.map(|state| match state {
            AttemptStateQuery::Success => AttemptState::Success,
            AttemptStateQuery::Failure => AttemptState::Failure,
        }),
        offset: query.offset,
        limit: query.limit,
    };
    let found = call.run(input).await?;
    Ok(Json(found.into_iter().map(delivery_attempt).collect()))
}

async fn attempt(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    IdPath(attempt, _): AttemptPath,
) -> Result<Json<DeliveryAttempt>, ApiError> {
    let found = call.run(Attempt { project, attempt }).await?;
    Ok(Json(delivery_attempt(found)))
}

fn message(message: Message) -> HookMessage {
    HookMessage {
        id: message.id,
        project_id: message.project.to_string(),
        dataset: message.dataset,
        created_at: message.created_at,
        failure_count: message.failure_count,
        payload: message.payload,
        result_code: message.result_code,
        status: message.status,
    }
}

/// An attempt as the CLI reads it: recorded when it ends, so never in
/// progress; failed when it has a reason.
fn delivery_attempt(attempt: Recorded) -> DeliveryAttempt {
    DeliveryAttempt {
        id: attempt.id,
        project_id: attempt.project.to_string(),
        hook_id: attempt.hook.to_string(),
        message_id: attempt.message,
        created_at: attempt.created_at,
        updated_at: Some(attempt.updated_at),
        in_progress: false,
        is_failure: attempt.failure_reason.is_some(),
        failure_reason: attempt.failure_reason,
        result_code: attempt.result_code,
        result_body: attempt.result_body,
        duration: Some(attempt.duration),
    }
}

/// An id segment of the log routes, named by `N`: any text (an id that
/// names nothing is the command's 404).
struct IdPath<N>(String, PhantomData<fn() -> N>);

/// The name of an [`IdPath`] segment.
trait SegmentName {
    const NAME: &'static str;
}

/// `{message}`.
struct MessageSegment;

/// `{attempt}`.
struct AttemptSegment;

impl SegmentName for MessageSegment {
    const NAME: &'static str = "message";
}

impl SegmentName for AttemptSegment {
    const NAME: &'static str = "attempt";
}

type MessagePath = IdPath<MessageSegment>;
type AttemptPath = IdPath<AttemptSegment>;

from_parts_extractor!([N: SegmentName,] IdPath<N>, |parts| {
    param(parts, N::NAME).map(|id| Self(id, PhantomData))
});
