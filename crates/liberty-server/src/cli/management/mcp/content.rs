//! Selected-project MCP wiring. Never send provider errors containing GROQ,
//! parameters or document data to a client or log them.

use std::pin::Pin;
use std::sync::Arc;

use liberty_api::{ApiError, ProjectQuery, ProjectReads};
use liberty_core::{ContentMcpPolicy, DatasetScope, Rev};
use liberty_manage::{
    Error, Missing, ProjectIdentity, Requirement, Result, TargetLevel, ValidationError, content,
};
use liberty_wire::actions::Action as WireAction;
use serde_json::Value;

/// Shared data-plane adapter backing Content MCP (`Reader`) and `groq.explain`
/// (`GroqExplainer`) over one [`ProjectReads`] instance and its `QueryCache`.
pub(crate) struct Reader(pub(crate) Arc<ProjectReads>);

impl Reader {
    pub(crate) fn new(reads: ProjectReads) -> Self {
        Self(Arc::new(reads))
    }
}

impl content::GroqExplainer for Reader {
    fn explain(
        &self,
        identity: ProjectIdentity,
        scope: DatasetScope,
        request: content::Explain,
    ) -> Pin<Box<dyn Future<Output = Result<content::ExplainResult>> + Send + '_>> {
        Box::pin(async move {
            let query = ProjectQuery {
                text: request.query,
                params: request.params,
                version: liberty_core::api_version!(2025, 2, 19),
                perspective: request.perspective,
            };
            self.0
                .explain(identity, &scope, query)
                .await
                .map_err(explain_refusal)
        })
    }
}

impl content::Reader for Reader {
    fn read(
        &self,
        identity: ProjectIdentity,
        scope: DatasetScope,
        read: content::Read,
    ) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + '_>> {
        Box::pin(async move {
            match read {
                content::Read::Document(id) => self.0.document(identity, &scope, &id).await,
                content::Read::Query {
                    text,
                    params,
                    perspective,
                } => {
                    let query = ProjectQuery {
                        text,
                        params,
                        version: liberty_core::api_version!(2025, 2, 19),
                        perspective,
                    };
                    self.0.query(identity, &scope, query).await
                }
            }
            .map_err(|error| content_refusal(error, ContentOp::Read))
        })
    }

    fn write(
        &self,
        identity: ProjectIdentity,
        scope: DatasetScope,
        action: WireAction<Value, Value>,
        dry_run: bool,
        if_revision: Option<Rev>,
    ) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + '_>> {
        Box::pin(async move {
            Box::pin(self.0.action(
                identity,
                &scope,
                action,
                liberty_core::api_version!(2025, 2, 19),
                dry_run,
                if_revision,
            ))
            .await
            .map_err(|error| content_refusal(error, ContentOp::Write))
        })
    }
}

fn explain_refusal(error: ApiError) -> Error {
    match error {
        ApiError::QueryParse { description, .. } => ValidationError::Field {
            field: "query",
            reason: format!("GROQ syntax error: {description}"),
        }
        .into(),
        ApiError::BadRequest { description, .. } => ValidationError::Field {
            field: "query",
            reason: description,
        }
        .into(),
        other => content_refusal(other, ContentOp::Read),
    }
}

#[derive(Clone, Copy)]
enum ContentOp {
    Read,
    Write,
}

fn content_refusal(error: ApiError, op: ContentOp) -> Error {
    match error {
        ApiError::Timeout { .. } | ApiError::StatementTimeout => return Error::Timeout,
        ApiError::Overloaded(_) | ApiError::Unavailable(_) => return Error::Unavailable,
        _ => {}
    }
    match (op, error.status().as_u16()) {
        (ContentOp::Read, 401 | 403) => Error::Forbidden {
            missing: Requirement::ContentRead,
        },
        (ContentOp::Write, 401 | 403) => Error::Forbidden {
            missing: Requirement::ContentWrite(ContentMcpPolicy::Drafts),
        },
        (ContentOp::Read, 404) => Error::NotFound(Missing::Target(TargetLevel::Dataset)),
        (ContentOp::Write, 404) => Error::NotFound(Missing::Document),
        (ContentOp::Write, 409) => ValidationError::Field {
            field: "arguments",
            reason: "content write conflicted with the current document or release state".to_owned(),
        }
        .into(),
        (ContentOp::Read, 400 | 413) => ValidationError::Field {
            field: "arguments",
            reason: "invalid or oversized read. Check the GROQ syntax, parameters and result size"
                .to_owned(),
        }
        .into(),
        (ContentOp::Write, 400 | 413) => ValidationError::Field {
            field: "arguments",
            reason: "invalid or oversized content write; check ids, patch operations and document fields"
                .to_owned(),
        }
        .into(),
        (ContentOp::Read, _) => Error::ContentRead(Box::new(error)),
        (ContentOp::Write, _) => Error::ContentWrite(Box::new(error)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn explain_refusal_maps_timeout_and_overload_without_500() {
        let timeout = explain_refusal(ApiError::Timeout {
            duration: Duration::from_secs(5),
            gate: None,
        });
        assert_eq!(timeout.http_status(), 504, "got {timeout:?}");

        let stmt_timeout = explain_refusal(ApiError::StatementTimeout);
        assert_eq!(stmt_timeout.http_status(), 504, "got {stmt_timeout:?}");

        let overloaded = explain_refusal(ApiError::Overloaded(None));
        assert_eq!(overloaded.http_status(), 503, "got {overloaded:?}");

        let unavailable = explain_refusal(ApiError::Unavailable("pg down".to_owned()));
        assert_eq!(unavailable.http_status(), 503, "got {unavailable:?}");
    }
}
