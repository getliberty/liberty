//! The CDN handler: the request as a typed `ServeRequest`, and the
//! `ServeOutcome` as an axum response. Nothing else: what to serve, and
//! with which headers, is `liberty-assets`' decision.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{MatchedPath, State};
use axum::response::{IntoResponse, Response};
use futures_util::TryStreamExt as _;
use headers::HeaderMapExt;
use http::header::ACCEPT;
use http::{HeaderMap, StatusCode, Uri};
use liberty_assets::{
    AssetError, AssetResponse, BlobBody, CdnQuery, CdnTarget, Conditional, ResponseHeaders,
    ServeOutcome, ServeRequest,
};
use liberty_core::{AssetId, CdnPath, DatasetScope, ProjectId};

use crate::error::ApiError;
use crate::extract::{DatasetName, ProjectCaller, decode};
use crate::state::AppState;

/// Serves `/images/…` and `/files/…`. The path's project is the caller's
/// (on a project host, the host's own), and the caller is authenticated
/// for it: a private-asset dataset needs its token.
pub(super) async fn serve(
    State(state): State<Arc<AppState>>,
    caller: ProjectCaller,
    route: MatchedPath,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // A path `CdnPath` refuses answers as the `{dataset}` extractor did
    // first: its errors (400) win, even where assets are not served; every
    // other fault is a 404. A valid path is parsed once.
    let path = CdnPath::parse(uri.path());
    if path.is_err() {
        DatasetName::in_path(route.as_str(), uri.path())?;
    }
    let Some(assets) = &state.assets else {
        return Err(ApiError::NotImplemented {
            method: http::Method::GET,
            path: uri.path().to_owned(),
        });
    };
    let request = ServeRequest {
        target: target(path.map_err(not_found)?, &caller.project)?,
        query: CdnQuery::new(uri.query()),
        accept: headers.get(ACCEPT).cloned(),
        conditional: Conditional {
            if_match: headers.typed_get(),
            if_unmodified_since: headers.typed_get(),
            if_none_match: headers.typed_get(),
            if_modified_since: headers.typed_get(),
            if_range: headers.typed_get(),
        },
        range: headers.typed_get(),
        identity: caller.identity.0,
    };
    Ok(response(assets.serve(request).await?))
}

/// The asset `path` names, parsed once by [`CdnPath`] (the one home of
/// its syntax). Its project is the `{project}` segment `caller` was
/// authenticated for (checked against the host by `ProjectPath`). A path
/// that names no asset Liberty can store (a malformed file name, a hash
/// that is not a SHA-1, a vanity name that is not UTF-8) is the same 404
/// as an unknown asset; the reason is logged.
fn target(path: CdnPath, caller: &ProjectId) -> Result<CdnTarget, ApiError> {
    // The same segment `ProjectPath` read: a mismatch is a wiring bug, and
    // never serves another project's asset.
    if path.project != *caller {
        return Err(ApiError::ProjectNotFound);
    }
    let asset = AssetId::try_from(path.asset).map_err(not_found)?;
    let vanity = match path.vanity {
        Some(raw) => Some(decode(&raw).map_err(not_found)?.into_owned()),
        None => None,
    };
    Ok(CdnTarget {
        scope: DatasetScope {
            project: path.project,
            dataset: path.dataset,
        },
        asset,
        vanity,
    })
}

/// A path that names no asset: 404, with why at debug level.
fn not_found(reason: impl std::fmt::Display) -> ApiError {
    tracing::debug!(%reason, "CDN path names no asset");
    AssetError::NotFound.into()
}

fn response(outcome: ServeOutcome) -> Response {
    match outcome {
        ServeOutcome::Full(asset) => with_body(StatusCode::OK, asset),
        ServeOutcome::Partial(asset) => with_body(StatusCode::PARTIAL_CONTENT, asset),
        ServeOutcome::NotModified(headers) => bodiless(StatusCode::NOT_MODIFIED, headers),
        ServeOutcome::PreconditionFailed(headers) => {
            bodiless(StatusCode::PRECONDITION_FAILED, headers)
        }
        ServeOutcome::RangeNotSatisfiable(headers) => {
            bodiless(StatusCode::RANGE_NOT_SATISFIABLE, headers)
        }
    }
}

fn with_body(status: StatusCode, AssetResponse { headers, body }: AssetResponse) -> Response {
    let body = match body {
        BlobBody::Bytes(bytes) => Body::from(bytes),
        // A store failure mid-body can no longer change the status: the
        // connection is cut, and the cause is logged here.
        BlobBody::Stream(stream) => Body::from_stream(stream.inspect_err(|error| {
            tracing::warn!(%error, "asset body stream failed");
        })),
    };
    (status, headers.into_map(), body).into_response()
}

fn bodiless(status: StatusCode, headers: ResponseHeaders) -> Response {
    (status, headers.into_map()).into_response()
}
