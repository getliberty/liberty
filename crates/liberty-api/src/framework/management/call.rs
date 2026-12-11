//! [`ManagementCall`]: what admission hands a management handler, and the
//! one way it runs its command through the pipeline.

use std::num::NonZeroU8;
use std::sync::Arc;

use axum::{Extension, Json};
use liberty_core::ProjectId;
use liberty_manage::{CallContext, Handler, Mode, Outcome};

use super::Management;
use super::answers::{AdmissionAnswers, Answers, admission_error};
use super::route::{Admission, BoundCommand};
use crate::error::ApiError;
use crate::extract::ApiVersion;

/// Converts an extracted HTTP path parameter into a `()`-returning delete
/// management command.
pub(crate) trait IntoDelete<C> {
    /// Builds the delete command for this path segment.
    fn into_delete(self) -> C;
}

/// Generic HTTP `DELETE` handler for a `()`-returning management command whose
/// input converts from the extracted path segment `P`.
pub(crate) async fn delete_with<P, C, R>(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    id: P,
) -> Result<Json<R>, ApiError>
where
    P: IntoDelete<C>,
    C: Handler<Output = ()>,
    R: From<bool>,
{
    call.run(id.into_delete()).await?;
    Ok(Json(R::from(true)))
}

/// Installed only after authentication, for the command the request's
/// method runs. Holds the same service that checked the credential (bearer
/// admission; the pipeline loads memberships after rate limits) or the
/// caller's one-project memberships (project admission).
#[derive(Clone)]
pub(crate) struct ManagementCall {
    pub(super) bound: BoundCommand,
    pub(super) management: Arc<Management>,
    pub(super) context: CallContext,
    pub(super) admission: Admission,
}

impl ManagementCall {
    pub(crate) async fn run<C: Handler>(&self, command: C) -> Result<C::Output, ApiError> {
        self.run_answering(command, &AdmissionAnswers).await
    }

    /// The whole list of a paged list command, as the hosted API answers a
    /// list (none cut off): runs `page(after, size)` from the start, each
    /// next page after the `cursor` of the last item so far, until a page
    /// comes back shorter than `size`. O(pages) calls.
    pub(crate) async fn run_every_page<C, T, K>(
        &self,
        size: NonZeroU8,
        cursor: impl Fn(&T) -> K,
        mut page: impl FnMut(Option<K>, NonZeroU8) -> C,
    ) -> Result<Vec<T>, ApiError>
    where
        C: Handler<Output = Vec<T>>,
    {
        let mut all = Vec::new();
        loop {
            let next = self.run(page(all.last().map(&cursor), size)).await?;
            let done = next.len() < usize::from(size.get());
            all.extend(next);
            if done {
                return Ok(all);
            }
        }
    }

    /// Runs `command`; a refusal answers as `answers` says, else as the
    /// route's admission does.
    pub(crate) async fn run_answering<C: Handler>(
        &self,
        command: C,
        answers: &impl Answers,
    ) -> Result<C::Output, ApiError> {
        self.bound.verify(&command)?;
        self.execute(command, answers).await
    }

    /// Runs an instance-level `command` that addresses `project` (`None`:
    /// none, such as the caller's own access requests); on a project host
    /// that project must be the host's.
    pub(crate) async fn run_addressing<C: Handler>(
        &self,
        project: Option<&ProjectId>,
        command: C,
    ) -> Result<C::Output, ApiError> {
        self.bound.verify_addressing(&command, project)?;
        self.execute(command, &AdmissionAnswers).await
    }

    async fn execute<C: Handler>(
        &self,
        command: C,
        answers: &impl Answers,
    ) -> Result<C::Output, ApiError> {
        let result = self
            .management
            .service
            .run(&self.context, command, Mode::Apply, None)
            .await
            .map_err(|error| {
                answers
                    .answer(error)
                    .unwrap_or_else(|error| admission_error(self.admission, error))
            })?;
        match result {
            Outcome::Applied(value) => Ok(value),
            Outcome::WouldApply(_) => Err(ApiError::internal("unexpected management dry run")),
        }
    }
}
