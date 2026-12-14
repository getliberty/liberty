//! One attempt's request, built from its claimed message and opened hook.

use liberty_core::{Clock, ClockError, DocumentId, DocumentIdError};
use liberty_groq::DateTime;
use liberty_manage::webhook::{Delivery, DeliveryError, DeliveryRequest, HookProfile, Operation};
use liberty_store::ClaimedMessage;

/// Why a stored message cannot become a request: its message fails
/// without an attempt.
#[derive(Debug, thiserror::Error)]
pub(super) enum RequestError {
    /// The stored document id does not parse.
    #[error("stored document id: {0}")]
    Document(#[from] DocumentIdError),
    /// The stored operation is not one a hook fires on.
    #[error("stored operation {0:?} is not create, update or delete")]
    Operation(String),
    /// The clock that stamps `sanity-webhook-signature` failed.
    #[error("clock: {0}")]
    Clock(#[from] ClockError),
    /// The request could not be built (a header value).
    #[error(transparent)]
    Delivery(#[from] DeliveryError),
}

/// The headers and body of `message`'s attempt now.
pub(super) fn request(
    message: &ClaimedMessage,
    hook: &HookProfile,
    clock: &dyn Clock,
) -> Result<DeliveryRequest, RequestError> {
    let document: DocumentId = message.document.parse()?;
    let operation = Operation::from_name(&message.operation)
        .ok_or_else(|| RequestError::Operation(message.operation.clone()))?;
    let sent_at = clock.timestamp()?;
    let delivery = Delivery {
        webhook: &hook.id,
        project: &hook.project,
        dataset: &message.dataset,
        document: &document,
        operation,
        transaction: &message.transaction,
        transaction_time: DateTime::from(message.transaction_time),
        idempotency_key: &message.id,
        headers: &hook.config.headers,
        signer: hook.signer.as_ref(),
        sent_at: DateTime::from(sent_at),
    };
    Ok(delivery.request_for(message.payload.clone().into_bytes())?)
}
