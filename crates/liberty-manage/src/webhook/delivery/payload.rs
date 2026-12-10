//! One delivery's headers and body (MGMT-R §5.2, `D:webhooks`). The body
//! is serialized once and signed over exactly those bytes. Transport
//! headers (`host`, `content-length`, `connection`, `accept-encoding`) are
//! the HTTP client's (the delivery worker: decision
//! `2026-12-17-webhook-delivery`).

use http::header::{CONTENT_TYPE, InvalidHeaderValue, USER_AGENT};
use http::{HeaderMap, HeaderName, HeaderValue};
use liberty_core::{DatasetName, DocumentId, ProjectId, TransactionId, WebhookId};
use liberty_groq::{DateTime, Value};

use super::super::headers::CustomHeaders;
use super::super::rule::Operation;
use super::signature::{SIGNATURE_HEADER, Signer};

const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");
const TRANSACTION_ID: HeaderName = HeaderName::from_static("sanity-transaction-id");
const TRANSACTION_TIME: HeaderName = HeaderName::from_static("sanity-transaction-time");
const DATASET: HeaderName = HeaderName::from_static("sanity-dataset");
const DOCUMENT_ID: HeaderName = HeaderName::from_static("sanity-document-id");
const PROJECT_ID: HeaderName = HeaderName::from_static("sanity-project-id");
const WEBHOOK_ID: HeaderName = HeaderName::from_static("sanity-webhook-id");
const OPERATION: HeaderName = HeaderName::from_static("sanity-operation");
const JSON: HeaderValue = HeaderValue::from_static("application/json");
const AGENT: HeaderValue = HeaderValue::from_static("Sanity.io webhook delivery");

/// What one delivery of one change says about it.
#[derive(Debug, Clone, Copy)]
pub struct Delivery<'a> {
    /// The hook.
    pub webhook: &'a WebhookId,
    /// The hook's project.
    pub project: &'a ProjectId,
    /// The dataset the change happened in.
    pub dataset: &'a DatasetName,
    /// The changed document.
    pub document: &'a DocumentId,
    /// The change's operation.
    pub operation: Operation,
    /// The change's transaction.
    pub transaction: &'a TransactionId,
    /// When the transaction committed.
    pub transaction_time: DateTime,
    /// The same on every attempt of one message (the message id;
    /// unverified: settle with fixture `mgmt-hook-delivery-headers`).
    pub idempotency_key: &'a str,
    /// The hook's custom headers.
    pub headers: &'a CustomHeaders,
    /// The hook's signer, when it has a secret.
    pub signer: Option<&'a Signer>,
    /// When this attempt is sent: the signature's timestamp.
    pub sent_at: DateTime,
}

/// A delivery's headers and body. Custom header values and the signature
/// are marked sensitive, so `Debug` hides them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryRequest {
    /// Every header but the transport's.
    pub headers: HeaderMap,
    /// The JSON body.
    pub body: Vec<u8>,
}

/// Why a delivery could not be built.
#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    /// The body exceeds the byte limit.
    #[error("webhook body: {0}")]
    Body(liberty_groq::Error),
    /// A header value that is not valid HTTP header text (ids are ASCII by
    /// construction, so this means a bug upstream).
    #[error("webhook header value: {0}")]
    HeaderValue(#[from] InvalidHeaderValue),
}

impl Delivery<'_> {
    /// The request for `body`, serialized to at most `max_body_bytes`.
    /// Custom headers come first, so none replaces a `sanity-*` header
    /// or the signature (unverified: settle with fixture
    /// `mgmt-hook-custom-header-collision`). `O(body + headers)`.
    pub fn request(
        &self,
        body: &Value,
        max_body_bytes: u64,
    ) -> Result<DeliveryRequest, DeliveryError> {
        self.request_for(serialized(body, max_body_bytes)?)
    }

    /// The request for a body serialized before ([`serialized`]: a
    /// message's payload, the same bytes on every attempt).
    /// `O(body + headers)`.
    pub fn request_for(&self, body: Vec<u8>) -> Result<DeliveryRequest, DeliveryError> {
        let mut headers = HeaderMap::with_capacity(16);
        self.headers.apply_to(&mut headers);
        let text = |text: &str| HeaderValue::from_str(text);
        headers.insert(IDEMPOTENCY_KEY, text(self.idempotency_key)?);
        headers.insert(CONTENT_TYPE, JSON);
        headers.insert(USER_AGENT, AGENT);
        headers.insert(TRANSACTION_ID, text(self.transaction.as_str())?);
        headers.insert(TRANSACTION_TIME, text(&self.transaction_time.to_string())?);
        headers.insert(DATASET, text(self.dataset.as_str())?);
        headers.insert(DOCUMENT_ID, text(&self.document.to_string())?);
        headers.insert(PROJECT_ID, text(self.project.as_str())?);
        headers.insert(WEBHOOK_ID, text(self.webhook.as_str())?);
        headers.insert(OPERATION, HeaderValue::from_static(self.operation.as_str()));
        if let Some(signer) = self.signer {
            headers.insert(SIGNATURE_HEADER, signer.sign(self.sent_at, &body)?);
        }
        Ok(DeliveryRequest { headers, body })
    }
}

/// `body` as the JSON a delivery sends, at most `max_body_bytes`.
pub fn serialized(body: &Value, max_body_bytes: u64) -> Result<Vec<u8>, DeliveryError> {
    // No deadline: the body is bounded by its byte cap.
    body.to_json_bytes(max_body_bytes, None)
        .map_err(DeliveryError::Body)
}
