//! The transactions stream as NDJSON: one
//! [`TransactionLogEntry`] per line, stored effects and mutations passed
//! through as raw JSON text. A failure after the 200 is sent becomes one
//! last `{"error":{…}}` line, which Studio reads as the stream's error;
//! never a silently short stream.

use std::collections::BTreeMap;
use std::convert::Infallible;

use axum::body::{Body, Bytes};
use axum::response::Response;
use futures_util::StreamExt;
use futures_util::stream::{self, BoxStream};
use http::{HeaderValue, header};
use liberty_core::SYSTEM_IDENTITY;
use liberty_store::{HistoryTransaction, StoreError, TransactionPages, TransactionsPage};
use liberty_wire::TransactionLogEntry;
use serde_json::value::RawValue;

use crate::admission::store_slot::StoreSlot;
use crate::admission::{PageSlotBudget, RequestBudget};
use crate::error::ApiError;

/// The stream's `Content-Type` (OQ-15 default).
const NDJSON: &str = "application/x-ndjson";

/// A 200 streaming the pages of `pages`, one line per transaction. Each
/// page holds a store slot only while the store reads it (like a
/// listener, `admission::store_slot`), so a client that reads slowly holds
/// none and cannot starve the other store work. Drops `body_memory` and
/// `result_memory` before creating the stream so long-lived readers never
/// pin request-text memory.
pub(super) fn response(pages: TransactionPages, budget: RequestBudget) -> Response {
    ndjson_response(Body::from_stream(chunks(
        pages,
        budget.into_page_slot_budget(),
    )))
}

/// A 200 whose `body` is NDJSON (the history and export streams).
pub(crate) fn ndjson_response(body: Body) -> Response {
    let mut response = Response::new(body);
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(NDJSON));
    response
}

/// A page's `chunk` of lines, closed: the store `failure` that cut the
/// page short, if any, as one last line in the stream's own shape
/// (`error_line`). The flag says whether that line ends the stream.
pub(crate) fn close_page(
    mut chunk: Vec<u8>,
    failure: Option<StoreError>,
    error_line: fn(&ApiError) -> Bytes,
) -> (Bytes, bool) {
    let ended = failure.is_some();
    if let Some(failure) = failure {
        chunk.extend_from_slice(&error_line(&ApiError::from(failure)));
    }
    (Bytes::from(chunk), ended)
}

/// One chunk per page: its lines, then, on a failure, the error line and
/// the end.
fn chunks(
    pages: TransactionPages,
    budget: PageSlotBudget,
) -> BoxStream<'static, Result<Bytes, Infallible>> {
    stream::unfold(Some((pages, budget)), |state| async move {
        let (mut pages, budget) = state?;
        let page = match StoreSlot::take_for_page(&budget).await {
            Ok(slot) => {
                let page = pages.next_page().await.map_err(ApiError::from);
                drop(slot);
                page
            }
            Err(error) => Err(error),
        };
        match page {
            Ok(None) => None,
            Ok(Some(page)) => {
                let (chunk, ended) = page_lines(page);
                Some((Ok(chunk), (!ended).then_some((pages, budget))))
            }
            Err(error) => Some((Ok(error_line(&error)), None)),
        }
    })
    .boxed()
}

/// A page's lines, and whether a failure ended the stream with them.
fn page_lines(page: TransactionsPage) -> (Bytes, bool) {
    let mut chunk = Vec::new();
    for transaction in &page.transactions {
        match line(transaction) {
            Ok(bytes) => chunk.extend_from_slice(&bytes),
            Err(error) => {
                chunk.extend_from_slice(&error_line(&error));
                return (Bytes::from(chunk), true);
            }
        }
    }
    close_page(chunk, page.failure, error_line)
}

/// One transaction's line, newline included.
fn line(transaction: &HistoryTransaction) -> Result<Bytes, ApiError> {
    let mut effects = BTreeMap::new();
    for document in &transaction.documents {
        effects.insert(document.id.to_string(), raw(&document.effects)?);
    }
    let entry = TransactionLogEntry {
        id: transaction.txn.clone(),
        timestamp: transaction.committed_at.event_text(),
        author: transaction
            .author
            .clone()
            .unwrap_or_else(|| SYSTEM_IDENTITY.to_owned()),
        document_ids: transaction.documents.iter().map(|d| d.id.clone()).collect(),
        effects: Some(effects),
        mutations: transaction.mutations.as_deref().map(raw).transpose()?,
    };
    let mut bytes = serde_json::to_vec(&entry)
        .map_err(|error| ApiError::internal(format!("history line: {error}")))?;
    bytes.push(b'\n');
    Ok(Bytes::from(bytes))
}

/// Stored JSON text, borrowed as is.
fn raw(text: &str) -> Result<&RawValue, ApiError> {
    serde_json::from_str(text).map_err(|error| {
        ApiError::from(StoreError::InvalidStoredValue {
            column: "txn_log",
            value: text.chars().take(80).collect(),
            reason: error.to_string(),
        })
    })
}

/// The line that ends a failed stream.
fn error_line(error: &ApiError) -> Bytes {
    let mut bytes = serde_json::to_vec(&error.stream_error()).unwrap_or_else(|failure| {
        // A body of strings always serializes; should it not, the stream
        // still ends in an error line, and the cause is logged.
        tracing::error!(%failure, error = ?error.code(), "history error line");
        br#"{"error":{"description":"Internal Server Error"}}"#.to_vec()
    });
    bytes.push(b'\n');
    Bytes::from(bytes)
}
