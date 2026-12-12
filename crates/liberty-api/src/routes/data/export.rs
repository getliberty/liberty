//! `GET /v{v}/data/export/{dataset}`: NDJSON stream of
//! stored documents, keyset-paginated over `public.documents` with `ReadAccess`
//! SQL pushdown and exact residual GROQ grant enforcement.
//!
//! Stored `documents.body` UTF-8 JSON text is written straight into each chunk
//! with zero re-serialization (preserving exact key order). Every page comes
//! from one store snapshot (the hosted export is a point-in-time snapshot;
//! in cursor mode, one per request), which pins one pooled connection from
//! the first page to the last. The export holds an export slot for exactly
//! that long: its own gate, carved out of the pool beside the query slots
//! and the reserve (`PoolPartition`), taken before any other work and
//! refused at once when full (503 with `Retry-After`, before any body), so
//! stalled exports never take GROQ's connections or the reserve
//! ([`StoreSlot`], held only to resolve access and the dataset). A snapshot
//! whose reader falls below the result rate floor
//! (`HttpLimits::result_rate`), outlives an operator's optional maximum
//! lifetime, or is left idle past the store's bound ends the stream with
//! the hosted error line. The snapshot is taken when the first
//! page is read, right after admission and the dataset lookup: that is the
//! export's point in time.

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use futures_util::StreamExt as _;
use futures_util::stream::{self, BoxStream};
use liberty_core::{DatasetScope, DocumentId};
use liberty_store::{ExportPage, ExportPages, ExportRequest};
use liberty_wire::error::codes::STREAM_INTERNAL_ERROR_LINE;
use liberty_wire::{ExportCursor, ExportCursorLine, ExportMode, ExportParams};
use tokio::time::Instant;

use crate::admission::peer::{ExportRefused, ExportSlot, ExportSlots, Peer};
use crate::admission::store_slot::StoreSlot;
use crate::admission::{GateKind, RequestBudget};
use crate::error::ApiError;
use crate::extract::{DatasetName, ProjectHost, RawQuery, RequestIdentity};
use crate::framework::{AuthNeed, EndpointSpec, GrantLookup, ResolvedReadAccess, Scope};
use crate::routes::history::{close_page, ndjson_response};
use crate::state::AppState;

/// The dataset export endpoint.
pub(crate) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/export/{dataset}",
    Scope::Dataset,
    AuthNeed::ReadAccess,
    route,
);

fn route() -> MethodRouter<Arc<AppState>> {
    get(export)
}

async fn export(
    State(state): State<Arc<AppState>>,
    RequestIdentity(identity): RequestIdentity,
    budget: RequestBudget,
    ProjectHost(project): ProjectHost,
    DatasetName(dataset): DatasetName,
    RawQuery(pairs): RawQuery,
) -> Result<Response, ApiError> {
    let params = ExportParams::parse(&pairs)?;
    let scope = DatasetScope { project, dataset };
    let export_slot = take_export_slot(&state.admission.exports, budget.peer)?;
    let slot = StoreSlot::take(&budget).await?;
    let resolved =
        ResolvedReadAccess::resolve(GrantLookup::Reserved(&state.grants), &scope, &identity)
            .await?;
    let ds = state.store.dataset(&scope).await?;
    drop(slot);

    let (after_id, deadline) = match params.mode {
        ExportMode::Full => (None, None),
        ExportMode::Cursor(cursor) => (
            cursor.map(ExportCursor::into_id),
            Some(Instant::now() + state.request_limits.export_cursor_window),
        ),
    };
    let request = ExportRequest {
        types: params.types,
        after_id,
        page_size: state.request_limits.export_page_size,
        min_rate: state.limits.result_rate(),
        max_snapshot: state.request_limits.export_max_snapshot,
    };
    let mut pages = state
        .store
        .export_documents(&ds, move |acl| resolved.for_acl(acl), request);

    match initial_page(&mut pages, deadline).await? {
        InitialOutcome::Empty => Ok(ndjson_response(Body::empty())),
        InitialOutcome::First(first) => {
            let state = StreamState {
                export_slot: pages.has_more().then_some(export_slot),
                pages,
                deadline,
                pending: Some(first),
                last_emitted_id: None,
            };
            Ok(ndjson_response(Body::from_stream(stream_chunks(state))))
        }
    }
}

/// Outcome of scanning ahead to the first authorized document before headers
/// are committed, so empty exports answer 200 and cursor-window expirations
/// with zero emitted documents answer 524.
enum InitialOutcome {
    Empty,
    First(ExportPage),
}

async fn initial_page(
    pages: &mut ExportPages,
    deadline: Option<Instant>,
) -> Result<InitialOutcome, ApiError> {
    loop {
        let Some(page) = pages.next_page().await? else {
            return Ok(InitialOutcome::Empty);
        };
        if !page.documents.is_empty() {
            return Ok(InitialOutcome::First(page));
        }
        if let Some(failure) = page.failure {
            return Err(ApiError::from(failure));
        }
        if !pages.has_more() {
            return Ok(InitialOutcome::Empty);
        }
        if deadline.is_some_and(|limit| Instant::now() >= limit) {
            return Err(ApiError::ExportCursorTimeout);
        }
    }
}

/// One of the export slots (for this peer and globally), at once, or the 503
/// every refused admission answers (`Retry-After`, counted under
/// `liberty.gate = peer_exports` or `export`).
fn take_export_slot(exports: &ExportSlots, peer: Option<Peer>) -> Result<ExportSlot, ApiError> {
    exports.try_acquire(peer).map_err(|refused| match refused {
        ExportRefused::PeerFull(peer) => {
            tracing::warn!(?peer, "export refused: peer holds its export share");
            ApiError::Overloaded(Some(GateKind::PeerExports))
        }
        ExportRefused::GlobalFull => {
            tracing::warn!("export refused: every export slot is taken");
            ApiError::Overloaded(Some(GateKind::Export))
        }
        ExportRefused::Closed => ApiError::internal("export admission gate closed"),
    })
}

struct StreamState {
    pages: ExportPages,
    /// Held while the store snapshot is open (dropped with the last page).
    export_slot: Option<ExportSlot>,
    deadline: Option<Instant>,
    pending: Option<ExportPage>,
    last_emitted_id: Option<DocumentId>,
}

fn stream_chunks(state: StreamState) -> BoxStream<'static, Result<Bytes, Infallible>> {
    stream::unfold(Some(state), |state| async move {
        let mut state = state?;
        if let Some(page) = state.pending.take() {
            let (chunk, ended) = encode_page(page, &mut state.last_emitted_id);
            return Some((Ok(chunk), (!ended).then_some(state)));
        }
        next_page_chunk(state).await
    })
    .boxed()
}

async fn next_page_chunk(
    mut state: StreamState,
) -> Option<(Result<Bytes, Infallible>, Option<StreamState>)> {
    loop {
        if !state.pages.has_more() {
            return None;
        }
        if state.deadline.is_some_and(|limit| Instant::now() >= limit) {
            let line = match state.last_emitted_id.take() {
                Some(last_id) => cursor_line(last_id),
                None => error_line(&ApiError::internal(
                    "export cursor elapsed without an emitted document id",
                )),
            };
            return Some((Ok(line), None));
        }
        let next = state.pages.next_page().await.map_err(ApiError::from);
        if !state.pages.has_more() {
            state.export_slot = None;
        }
        match next {
            Ok(None) => return None,
            Ok(Some(page)) if page.documents.is_empty() && page.failure.is_none() => {}
            Ok(Some(page)) => {
                let (chunk, ended) = encode_page(page, &mut state.last_emitted_id);
                return Some((Ok(chunk), (!ended).then_some(state)));
            }
            Err(error) => return Some((Ok(error_line(&error)), None)),
        }
    }
}

/// Concatenates raw stored JSON document texts (`\n`-delimited) without
/// re-serialization, appending a trailing error line if `page.failure` is set.
fn encode_page(page: ExportPage, last_emitted_id: &mut Option<DocumentId>) -> (Bytes, bool) {
    let capacity: usize = page
        .documents
        .iter()
        .map(|doc| doc.body.as_json().len() + 1)
        .sum();
    let mut chunk = Vec::with_capacity(capacity);
    for doc in page.documents {
        // `DocumentBody` is valid RFC 8259 JSON, where raw `\n`/`\r` cannot
        // appear inside strings; stripping any structural line breaks keeps
        // NDJSON framing intact even for pretty-printed stored bodies.
        let bytes = doc.body.as_json().as_bytes();
        if bytes.iter().any(|&b| b == b'\n' || b == b'\r') {
            chunk.extend(bytes.iter().copied().filter(|&b| b != b'\n' && b != b'\r'));
        } else {
            chunk.extend_from_slice(bytes);
        }
        chunk.push(b'\n');
        *last_emitted_id = Some(doc.id);
    }
    close_page(chunk, page.failure, error_line)
}

fn cursor_line(last_id: DocumentId) -> Bytes {
    let line = ExportCursorLine {
        next_cursor: ExportCursor::from_id(last_id).encode(),
    };
    let mut bytes = serde_json::to_vec(&line).unwrap_or_else(|failure| {
        tracing::error!(%failure, "export cursor line");
        return_fallback_error_bytes()
    });
    bytes.push(b'\n');
    Bytes::from(bytes)
}

/// The hosted mid-stream export error line, byte for byte: what every
/// internal failure, and a line that cannot be encoded, ends the stream with.
const INTERNAL_ERROR_LINE: &[u8] = STREAM_INTERNAL_ERROR_LINE.as_bytes();

/// `error` as the stream's last line (its classification logged by
/// `export_stream_error`).
fn error_line(error: &ApiError) -> Bytes {
    let body = error.export_stream_error();
    let mut bytes = if matches!(error, ApiError::Internal(_)) {
        INTERNAL_ERROR_LINE.to_vec()
    } else {
        serde_json::to_vec(&body).unwrap_or_else(|failure| {
            tracing::error!(%failure, error = ?error.code(), "export error line");
            return_fallback_error_bytes()
        })
    };
    bytes.push(b'\n');
    Bytes::from(bytes)
}

fn return_fallback_error_bytes() -> Vec<u8> {
    INTERNAL_ERROR_LINE.to_vec()
}
